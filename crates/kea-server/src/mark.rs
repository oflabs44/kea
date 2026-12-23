//! The mark on disk that says for which terminal the library works now, and the watch over how long
//! it takes. A server that dies in there leaves the mark, and the next one finds it.
//!
//! The mark must survive this process and not a power cut, so nothing waits for the disk.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, Thread};
use std::time::Duration;

use kea_protocol::state::WorkerId;
use kea_protocol::worker::{ProgramId, Time};

use crate::engine::Terminal;
use crate::sys;

const NAME: &str = "screen-at-work";
/// `<worker> <program> <time>` and the end of the line. Always as long, so that one takes the whole
/// place of the one before.
const LEN: usize = 8 + 1 + 20 + 1 + 20 + 1;
/// In the place of the first byte: nothing works.
const NOTHING: &[u8] = b"-";

/// The most processor time that one call may take. The longest honest one that is known takes 0.35 s,
/// at the largest size that a terminal can have. So this is only for one that never ends.
const LIMIT: Duration = Duration::from_secs(10);
/// How often the watch looks while something works.
const LOOK: Duration = Duration::from_millis(250);

/// The mark that a server left which died.
pub fn left(folder: &Path) -> Option<(Terminal, Time)> {
    let line = fs::read_to_string(folder.join(NAME)).ok()?;
    let mut words = line.strip_suffix('\n')?.split(' ');
    let worker = WorkerId::try_from(words.next()?.to_owned()).ok()?;
    let mut number = || words.next()?.parse::<u64>().ok();
    let (program, at) = (ProgramId(number()?), Time(number()?));
    Some(((worker, program), at))
}

/// An empty mark. When the disk takes nothing, the server goes on without one: a crash is then not
/// counted.
pub fn open(folder: &Path) -> io::Result<File> {
    let mut new = OpenOptions::new();
    new.write(true).create(true).truncate(true).mode(0o600);
    let file = new.open(folder.join(NAME));
    let whole = file.and_then(|file| file.write_all_at(&[b'-'; LEN], 0).map(|()| file));
    whole.or_else(|_| OpenOptions::new().write(true).open("/dev/null"))
}

/// For a server that ends because somebody wants it. The library can be at work until the last
/// moment, and that is no crash. It then writes to a file that has no name any more.
pub fn remove(folder: &Path) {
    let _ = fs::remove_file(folder.join(NAME));
}

/// All work of the library goes through [`Guard::with`].
pub struct Guard {
    mark: File,
    calls: Calls,
    watch: Thread,
    traps: Vec<Trap>,
}

/// Counts the calls into the library: odd while one runs.
#[derive(Clone, Default)]
pub struct Calls(Arc<AtomicU64>);

impl Calls {
    /// One call is over, and the next one begins.
    pub fn next(&self) {
        self.0.fetch_add(2, Ordering::Relaxed);
    }

    fn turn(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    fn now(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

impl Guard {
    /// Of the thread that calls this. Only that one may use it.
    pub fn new(mark: File) -> io::Result<Guard> {
        let (calls, clock) = (Calls::default(), sys::ThreadClock::of_this_thread()?);
        let watched = calls.clone();
        let watch = thread::Builder::new().name("screens watch".to_owned());
        let watch = watch.spawn(move || watch_over(&watched, &clock, LIMIT))?;
        Ok(Guard {
            mark,
            calls,
            watch: watch.thread().clone(),
            traps: traps(),
        })
    }

    /// Lets the library do something for a terminal. When that is more than one call, `act` says so
    /// between them.
    pub fn with<R>(&self, (worker, program): &Terminal, act: impl FnOnce(&Calls) -> R) -> R {
        let mut line = [0; LEN];
        let (worker, now) = (worker.as_str(), sys::now().0);
        // It has exactly this length.
        let _ = writeln!(&mut line[..], "{worker} {:020} {now:020}", program.0);
        let _ = self.mark.write_at(&line, 0);
        self.calls.turn();
        self.watch.unpark();
        let done = act(&self.calls);
        self.calls.turn();
        let _ = self.mark.write_at(NOTHING, 0);
        done
    }

    /// Where the first trap in this output begins, or its end.
    pub fn trap(&self, output: &[u8]) -> usize {
        let at = |trap: &Trap| find(output, &trap.bytes);
        self.traps
            .iter()
            .filter_map(at)
            .min()
            .unwrap_or(output.len())
    }

    /// Does what the trap at the start of this output says.
    pub fn spring(&self, output: &[u8]) {
        let sprung = |trap: &&Trap| output.starts_with(&trap.bytes);
        match self.traps.iter().find(sprung).map(|trap| trap.then) {
            Some(Then::Abort) => std::process::abort(),
            Some(Then::Hang) => loop {
                std::hint::spin_loop();
            },
            None => {}
        }
    }
}

/// Ends the server when one call takes too long. Only the time on a processor counts, so it can be
/// that the server stands still, or the machine sleeps. A call that waits for something without a
/// processor is not found.
fn watch_over(calls: &Calls, clock: &sys::ThreadClock, limit: Duration) {
    loop {
        let call = calls.now();
        if call.is_multiple_of(2) {
            // It wakes up with the next call, but not with each of many.
            thread::park();
            thread::sleep(LOOK);
            continue;
        }
        let begin = clock.busy();
        while calls.now() == call {
            if clock.busy().saturating_sub(begin) > limit {
                // The mark says for the next server which terminal it was.
                std::process::abort();
            }
            thread::sleep(LOOK);
        }
    }
}

/// Only for tests: output on which the server dies, just before the library gets it. Nobody knows
/// real output that does it.
struct Trap {
    bytes: Vec<u8>,
    then: Then,
}

#[derive(Clone, Copy)]
enum Then {
    Abort,
    Hang,
}

fn traps() -> Vec<Trap> {
    let trap = |(name, then)| {
        let bytes = std::os::unix::ffi::OsStringExt::into_vec(std::env::var_os(name)?);
        (!bytes.is_empty()).then_some(Trap { bytes, then })
    };
    let names = [
        ("KEA_TEST_SCREEN_ABORTS", Then::Abort),
        ("KEA_TEST_SCREEN_HANGS", Then::Hang),
    ];
    names.into_iter().filter_map(trap).collect()
}

fn find(all: &[u8], part: &[u8]) -> Option<usize> {
    all.windows(part.len()).position(|window| window == part)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As when the server is stopped, or the machine sleeps, in the middle of a call.
    #[test]
    fn a_call_that_stands_still_is_not_one_that_never_ends() {
        let (calls, clock) = (
            Calls::default(),
            sys::ThreadClock::of_this_thread().unwrap(),
        );
        let watched = calls.clone();
        calls.turn();
        // It ends this process when it is wrong.
        thread::spawn(move || watch_over(&watched, &clock, LOOK));
        thread::sleep(LOOK * 6);
        calls.turn();
    }

    #[test]
    fn a_mark_is_there_only_while_something_works() {
        let folder = std::env::temp_dir().join(format!("kea-mark-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        assert!(left(&folder).is_none());
        let guard = Guard::new(open(&folder).unwrap()).unwrap();
        assert!(left(&folder).is_none());
        let worker = WorkerId::try_from("0a1b2c3d".to_owned()).unwrap();
        for program in [7, u64::MAX] {
            let terminal = (worker.clone(), ProgramId(program));
            let (found, at) = guard.with(&terminal, |_| left(&folder)).unwrap();
            assert_eq!(found, terminal);
            assert!(sys::now().0 - at.0 < 5000);
            assert!(left(&folder).is_none());
        }
        fs::remove_file(folder.join(NAME)).unwrap();
        fs::remove_dir(&folder).unwrap();
    }
}
