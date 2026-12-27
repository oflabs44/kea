//! The agents that Kea can start and set up by name. Any other program can be an agent too: Kea only does not know it.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    Claude,
    Pi,
}

impl Harness {
    pub const ALL: [Harness; 2] = [Harness::Claude, Harness::Pi];

    /// Its word in a command, and the program that runs it.
    pub fn word(self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Pi => "pi",
        }
    }

    pub fn from_word(word: &str) -> Option<Harness> {
        Harness::ALL
            .into_iter()
            .find(|harness| harness.word() == word)
    }
}
