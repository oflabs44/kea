//! Which tests run beside each other. A test that floods, or that fails when something takes too
//! long, has the machine alone. So its limits say something about Kea, and not about the other tests.
//!
//! One binary is enough for this: `cargo test` runs the test binaries one after the other.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

enum Now {
    Free,
    /// So many places are taken, at least one. One test can have several.
    Beside(usize),
    Alone,
}

struct Tests {
    now: Now,
    /// How many wait to be alone. When it is free, they go first, one after the other. Else others
    /// would come in after each one, and the next would wait for all of these.
    want_alone: usize,
}

static TESTS: Mutex<Tests> = Mutex::new(Tests {
    now: Now::Free,
    want_alone: 0,
});
static CHANGED: Condvar = Condvar::new();

/// The place of a test, until this is dropped.
///
/// Not an `RwLock`: there, a test that waits to be alone can stop one that has a place from getting
/// its second, and then both wait for ever.
pub struct Room(());

impl Room {
    pub fn beside_others() -> Room {
        let mut tests = wait_while(tests(), |tests| match tests.now {
            Now::Free => tests.want_alone > 0,
            Now::Beside(_) => false,
            Now::Alone => true,
        });
        tests.now = match tests.now {
            Now::Beside(places) => Now::Beside(places + 1),
            Now::Free | Now::Alone => Now::Beside(1),
        };
        Room(())
    }

    /// The test must have no other place.
    pub fn alone() -> Room {
        let mut tests = tests();
        tests.want_alone += 1;
        let mut tests = wait_while(tests, |tests| !matches!(tests.now, Now::Free));
        tests.want_alone -= 1;
        tests.now = Now::Alone;
        Room(())
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let mut tests = tests();
        tests.now = match tests.now {
            Now::Beside(places) if places > 1 => Now::Beside(places - 1),
            Now::Free | Now::Beside(_) | Now::Alone => Now::Free,
        };
        CHANGED.notify_all();
    }
}

/// A test that failed does not stop the others.
fn tests() -> MutexGuard<'static, Tests> {
    TESTS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wait_while(
    tests: MutexGuard<'static, Tests>,
    busy: impl Fn(&Tests) -> bool,
) -> MutexGuard<'static, Tests> {
    let free = CHANGED.wait_while(tests, |tests| busy(tests));
    free.unwrap_or_else(PoisonError::into_inner)
}

/// Where each test makes its folder: `KEA_TEST_FOLDER`, or `TMPDIR`, or `/tmp`. The path of a socket has
/// at most 103 bytes on macOS, and the tests need up to 70 of them. The `TMPDIR` of a Mac is longer.
pub fn root() -> String {
    let short = |folder: &String| (1..=33).contains(&folder.len());
    let folder = (std::env::var("KEA_TEST_FOLDER").ok())
        .or_else(|| std::env::var("TMPDIR").ok().filter(short))
        .unwrap_or_else(|| "/tmp".to_owned());
    folder.trim_end_matches('/').to_owned()
}
