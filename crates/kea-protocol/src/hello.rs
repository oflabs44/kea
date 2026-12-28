//! The first frame of each side of every connection, and what two of them mean together.
//!
//! The fields of a hello never change or go away, or two versions could not find out that they do
//! not fit. A new one is optional.

use serde::{Deserialize, Serialize};

use crate::frame::{self, TooLong};

/// The kind of its frame.
pub const KIND: u8 = 1;

/// The first thing that each side sends. The side that connected sends it first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub versions: Versions,
    #[serde(flatten)]
    pub role: Role,
    pub machine: MachineId,
    /// The version of the program, such as `0.1.0`. Only to show it: nothing is decided from it.
    pub build: String,
}

impl Hello {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        frame::encode_json(KIND, self)
    }
}

/// Who says hello, with the fields that only this role has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Role {
    Server,
    Worker {
        /// Its process. The socket cannot say it: after a failed update, it still names the
        /// process that is gone.
        pid: u32,
    },
    /// A role from a newer version.
    #[serde(other)]
    Unknown,
}

/// Which Kea server this is, or belongs to: 32 hexadecimal digits in lower case, chosen at random.
///
/// A server makes it at its first start and keeps it with its state, so it is one for each user,
/// machine, and profile. A worker gets it from the server that starts it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MachineId(String);

impl TryFrom<String> for MachineId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<MachineId, Self::Error> {
        let fits = id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        fits.then_some(MachineId(id))
            .ok_or("a machine is 32 hexadecimal digits in lower case")
    }
}

impl From<MachineId> for String {
    fn from(id: MachineId) -> String {
        id.0
    }
}

/// The version of the protocol that a side speaks, and the oldest one it still works with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Unchecked")]
pub struct Versions {
    version: u32,
    oldest: u32,
}

#[derive(Deserialize)]
struct Unchecked {
    version: u32,
    oldest: u32,
}

impl TryFrom<Unchecked> for Versions {
    type Error = &'static str;

    fn try_from(from: Unchecked) -> Result<Versions, Self::Error> {
        (from.oldest <= from.version)
            .then_some(Versions::new(from.version, from.oldest))
            .ok_or("the oldest version is newer than the version")
    }
}

/// What two hellos mean together, seen from our side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement {
    /// Both speak `version`.
    Agreed { version: u32 },
    /// The other side is older than what we still work with: it must be updated.
    TooOld,
    /// The other side no longer works with our version: we must be updated.
    TooNew,
}

impl Versions {
    /// `oldest` must not be above `version`.
    pub const fn new(version: u32, oldest: u32) -> Versions {
        Versions { version, oldest }
    }

    pub const fn version(self) -> u32 {
        self.version
    }

    pub const fn oldest(self) -> u32 {
        self.oldest
    }

    pub fn agree(self, theirs: Versions) -> Agreement {
        if theirs.version < self.oldest {
            Agreement::TooOld
        } else if self.version < theirs.oldest {
            Agreement::TooNew
        } else {
            Agreement::Agreed {
                version: self.version.min(theirs.version),
            }
        }
    }
}
