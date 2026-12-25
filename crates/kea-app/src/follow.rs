//! A file of the person that applies when it is saved. A wrong one changes nothing, and the footer says why.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crate::link::Wake;

/// Between two looks at the file.
const LOOK: Duration = Duration::from_secs(1);

/// What counts now, and what is wrong with the file.
pub struct Kept<T> {
    pub now: T,
    file: State,
}

/// A right file makes it `Right`. With a wrong one, `Right` becomes `Before`, and the other two stay.
enum State {
    Right,
    /// What was there before the fault still counts.
    Before(String),
    /// The file was wrong from the start, so what Kea starts with counts.
    Start(String),
}

impl<T> Kept<T> {
    /// `start`: what counts when the file is wrong.
    pub fn new(read: Result<T, String>, start: impl FnOnce() -> T) -> Kept<T> {
        let (now, file) = match read {
            Ok(now) => (now, State::Right),
            Err(why) => (start(), State::Start(why)),
        };
        Kept { now, file }
    }

    pub fn take(&mut self, read: Result<T, String>) {
        self.file = match (read, &self.file) {
            (Ok(now), _) => {
                self.now = now;
                State::Right
            }
            (Err(why), State::Start(_)) => State::Start(why),
            (Err(why), State::Right | State::Before(_)) => State::Before(why),
        };
    }

    /// For the person, until the file is right. `what`: such as "keys".
    pub fn trouble(&self, what: &str) -> Option<String> {
        match &self.file {
            State::Right => None,
            State::Before(why) => Some(format!("{why}. The {what} from before still work.")),
            State::Start(why) => Some(format!(
                "{why}. Until it is right, the starting {what} work."
            )),
        }
    }
}

/// Reads the file, and again after each change, on a thread of its own.
pub fn follow<T: Send + 'static>(
    path: PathBuf,
    read: impl Fn(&Path) -> T + Send + 'static,
    wake: Wake,
) -> (T, mpsc::Receiver<T>) {
    let mut before = seen(&path);
    let first = read(&path);
    let (tell, reads) = mpsc::channel();
    std::thread::spawn(move || {
        // How many looks found no file, an empty one, or a link to nothing.
        let mut gone = 0_u32;
        loop {
            std::thread::sleep(LOOK);
            let now = seen(&path);
            gone = match now {
                Some(_) => 0,
                None => gone.saturating_add(1),
            };
            // An editor can take the file away, or empty it, for a moment while it saves. So it must be gone twice
            // before the window says so. Kea writes no new one now: the person may be moving it.
            // Before the reading: what changes during it is seen the next time.
            let is_new = (now.is_some() && now != before) || gone == 2;
            before = now;
            if is_new {
                if tell.send(read(&path)).is_err() {
                    return;
                }
                wake();
            }
        }
    });
    (first, reads)
}

/// Which file it is, and when it last changed. That time also changes with who may read it, and when an
/// older file takes its place. `None`: there is no file, or an empty one: some editors empty it before they write.
fn seen(path: &Path) -> Option<(u64, i64, i64)> {
    let about = fs::metadata(path).ok().filter(|about| about.len() > 0)?;
    Some((about.ino(), about.ctime(), about.ctime_nsec()))
}
