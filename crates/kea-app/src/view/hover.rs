//! The mouse over the elements of a view. An element can move away from the mouse because of what its `onHover` does, and
//! then come back, for ever. So each one hears the mouse once for each move of it, and the rest with the next move.

use super::parts::{Event, Part, any};

/// The mouse came over an element, or left it.
#[derive(Debug, Clone, PartialEq)]
pub struct Over {
    /// Its name, if it has one.
    pub id: Option<String>,
    /// The number of its function in the view.
    pub at: u64,
    pub is_on: bool,
}

#[derive(Default)]
pub struct Hovers {
    /// The functions that heard something since the last move.
    heard: Vec<u64>,
    /// What the others did not hear yet.
    waits: Vec<Over>,
}

impl Hovers {
    /// Gives it back when the view hears it now.
    pub fn hear(&mut self, over: Over) -> Option<Over> {
        if !self.heard.contains(&over.at) {
            self.heard.push(over.at);
            return Some(over);
        }
        // There and back again is nothing new.
        match self.waits.iter().position(|one| one.at == over.at) {
            Some(nth) => drop(self.waits.remove(nth)),
            None => self.waits.push(over),
        }
        None
    }

    /// The mouse moved. What the view hears now.
    pub fn moved(&mut self) -> Vec<Over> {
        self.heard.clear();
        let waits = std::mem::take(&mut self.waits);
        self.heard.extend(waits.iter().map(|over| over.at));
        waits
    }
}

/// Whether the view still has it: another draw can have other functions.
pub fn is_there(parts: &[Part], over: &Over) -> bool {
    any(parts, &|own| {
        own.id == over.id && own.hears(Event::Hover) == Some(over.at)
    })
}
