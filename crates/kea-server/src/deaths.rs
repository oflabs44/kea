//! What becomes of a screen on which a server died. The terminal library ends the whole process
//! when it finds a mistake of its own, and the next server would read the same output and die too.
//! So with each death, the next server tries less with that terminal:
//!
//! ```text
//!            death            death             death
//! On ----------------> Once ---------> Twice ----------> Off <-- death -- Recovered
//!  ^                                     |                ^ |                 ^
//!  |                                     +----- passed ---|-|-----------------+
//!  |                                                      | |
//!  +---- passed ---- Reset ------------- death -----------+ |
//!                      ^                                    |
//!                      +------- somebody resets it ---------+  (from every state)
//! ```
//!
//! A death right after a reset goes to `Off` at once: all steps before that would read output from
//! before the reset again, and nothing of that may come back.
//!
//! A death that comes more than [`FORGETS`] after the one before is a first one. All of it is in
//! [`next`] and [`takes`]. A `kill -9` in the wrong moment is a death too, because nobody can tell.

use std::io::{self, Write};
use std::path::Path;
use std::thread;

use kea_protocol::state::{PaneId, ScreenState};
use kea_protocol::worker::Time;

use crate::file::{self, Loaded};
use crate::mark;
use crate::model::HIGHEST;

/// After so long without a death, the ones before do not count, in ms.
const FORGETS: u64 = 10 * 60 * 1000;

#[derive(Clone, Copy)]
pub enum Event {
    /// A server died while it worked on the screen. The time is when that work began.
    Died(Time),
    /// The same, and the disk took nothing. Without the count, it could go on for ever.
    NotCounted,
    /// The worker has a picture from after all that was left out, so nobody reads that again.
    Passed,
    /// Somebody wants an empty screen from now on.
    Reset,
}

/// What a new screen takes of what the worker kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Takes {
    Everything,
    /// The saved picture, and no output until now.
    Picture,
    Nothing,
}

/// The one place where the state changes.
pub fn next(state: ScreenState, event: Event) -> ScreenState {
    use ScreenState::{Off, On, Once, Recovered, Reset, Twice};
    match (state, event) {
        (_, Event::Reset) => Reset,
        (_, Event::NotCounted) => Off,
        (Reset, Event::Passed) => On,
        (Twice { died }, Event::Passed) => Recovered { died },
        (On | Once { .. } | Recovered { .. } | Off, Event::Passed) => state,
        (Off | Reset, Event::Died(_)) => Off,
        // It was counted, and then that server was killed before it could remove the mark.
        (Once { died } | Twice { died } | Recovered { died }, Event::Died(at)) if at == died => {
            state
        }
        (Once { died: before }, Event::Died(died)) if is_soon(before, died) => Twice { died },
        (Twice { died: before } | Recovered { died: before }, Event::Died(died))
            if is_soon(before, died) =>
        {
            Off
        }
        (On | Once { .. } | Twice { .. } | Recovered { .. }, Event::Died(died)) => Once { died },
    }
}

/// The clock begins again with each start of the machine, and a time from before can be later.
fn is_soon(before: Time, now: Time) -> bool {
    (now.0.checked_sub(before.0)).is_some_and(|ago| ago <= FORGETS)
}

/// `None`: there is no screen.
pub fn takes(state: ScreenState) -> Option<Takes> {
    match state {
        ScreenState::On | ScreenState::Once { .. } | ScreenState::Recovered { .. } => {
            Some(Takes::Everything)
        }
        ScreenState::Twice { .. } => Some(Takes::Picture),
        ScreenState::Reset => Some(Takes::Nothing),
        ScreenState::Off => None,
    }
}

/// Looks if the server before this one died while it worked on a screen, and counts that. It is on
/// disk when this returns, so before the library gets anything of that terminal. When the disk
/// takes nothing, the library gets nothing either.
pub fn count(folder: &Path, loaded: &mut Loaded) {
    let Some(((worker, program), at)) = mark::left(folder) else {
        return;
    };
    let Some((pane, state)) = (loaded.model).screen(&worker, program, Event::Died(at)) else {
        // Its pane is gone.
        return;
    };
    let revision = (loaded.revision + 1).min(HIGHEST);
    let state = match file::save(folder, revision, &loaded.model) {
        Ok(()) => {
            loaded.saved = revision;
            state
        }
        // The server tries again to save this.
        Err(_) => {
            loaded.model.screen(&worker, program, Event::NotCounted);
            ScreenState::Off
        }
    };
    loaded.revision = revision;
    say(pane, state);
}

/// For the log. In a thread of its own, because it can be that nobody reads it and it is full.
fn say(PaneId(pane): PaneId, state: ScreenState) {
    let then = match state {
        ScreenState::Off => format!(
            "The screen is off now, and the program goes on. For an empty one: kea pane reset {pane}"
        ),
        ScreenState::Twice { .. } => {
            "It skips the output until now, so some can be missing on the screen".to_owned()
        }
        _ => "It reads the output again".to_owned(),
    };
    thread::spawn(move || {
        let _ = writeln!(
            io::stderr(),
            "kea serve: the last server ended while it worked on the screen of pane {pane}. {then}."
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60 * 1000;

    fn after(deaths: &[u64]) -> ScreenState {
        let died = |state, minute: &u64| next(state, Event::Died(Time(minute * MINUTE)));
        deaths.iter().fold(ScreenState::On, died)
    }

    #[test]
    fn three_deaths_switch_it_off_only_when_each_is_soon_after_the_last() {
        let died = |minute| Time(minute * MINUTE);
        assert_eq!(after(&[50]), ScreenState::Once { died: died(50) });
        assert_eq!(after(&[50, 60]), ScreenState::Twice { died: died(60) });
        assert_eq!(after(&[50, 60, 70]), ScreenState::Off);
        assert_eq!(after(&[50, 60, 71]), ScreenState::Once { died: died(71) });
        // It stays off, however long that is.
        assert_eq!(after(&[50, 60, 70, 900]), ScreenState::Off);
        // The same mark again, and a clock that began again.
        assert_eq!(after(&[50, 50, 50]), after(&[50]));
        assert_eq!(after(&[50, 60, 3]), after(&[3]));
        // After the output was skipped, the next server reads what comes, and it still counts.
        let recovered = next(after(&[50, 60]), Event::Passed);
        assert_eq!(takes(recovered), Some(Takes::Everything));
        assert_eq!(next(recovered, Event::Died(died(65))), ScreenState::Off);
    }

    #[test]
    fn nothing_from_before_a_reset_is_read_again() {
        let recovered = next(after(&[50, 60]), Event::Passed);
        let counted = [&[][..], &[50], &[50, 60], &[50, 60, 70]].map(after);
        for state in counted.into_iter().chain([recovered]) {
            let reset = next(state, Event::Reset);
            assert_eq!(takes(reset), Some(Takes::Nothing), "{state:?}");
            let died = next(reset, Event::Died(Time(80 * MINUTE)));
            assert_eq!(takes(died), None, "{state:?}");
            // And the count begins again.
            assert_eq!(next(reset, Event::Passed), ScreenState::On, "{state:?}");
        }
    }
}
