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

    /// What is wrong with the file.
    pub fn fault(&self) -> Option<&str> {
        match &self.file {
            State::Right => None,
            State::Before(why) | State::Start(why) => Some(why),
        }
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

/// A file, and how it was at the last look.
struct File {
    path: PathBuf,
    before: Option<Stamp>,
    /// How many looks found no file, an empty one, or a link to nothing.
    gone: u32,
}

impl File {
    fn new(path: PathBuf) -> File {
        let before = seen(&path);
        // One that is not there from the start did not go.
        let gone = if before.is_none() { 2 } else { 0 };
        File { path, before, gone }
    }

    /// An editor can take the file away, or empty it, for a moment while it saves. So it must be gone twice before the
    /// window says so. Kea writes no new one now: the person may be moving it.
    fn is_new(&mut self) -> bool {
        let now = seen(&self.path);
        self.gone = match now {
            Some(_) => 0,
            None => self.gone.saturating_add(1),
        };
        let is_new = (now.is_some() && now != self.before) || self.gone == 2;
        self.before = now;
        is_new
    }
}

/// Reads the file, and again after each change, on a thread of its own. `read` also gives the other files that it
/// read, also those that are not there. A change of one of them counts too.
pub fn follow<T: Send + 'static>(
    path: PathBuf,
    mut read: impl FnMut(&Path) -> (T, Vec<PathBuf>) + Send + 'static,
    wake: Wake,
) -> (T, mpsc::Receiver<T>) {
    let mut files = vec![File::new(path)];
    let first = read_all(&mut files, &mut read);
    let (tell, reads) = mpsc::channel();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(LOOK);
            // All of them, so that one save of two files is one change.
            let is_new = files
                .iter_mut()
                .filter_map(|file| file.is_new().then_some(()));
            if is_new.count() > 0 {
                if tell.send(read_all(&mut files, &mut read)).is_err() {
                    return;
                }
                wake();
            }
        }
    });
    (first, reads)
}

/// Looks at each file before it reads it: what changes during the reading is seen the next time.
fn read_all<T>(files: &mut Vec<File>, read: &mut impl FnMut(&Path) -> (T, Vec<PathBuf>)) -> T {
    loop {
        let (all, others) = read(&files[0].path);
        let mut at = 0;
        files.retain(|file| {
            at += 1;
            at == 1 || others.contains(&file.path)
        });
        let is_known = |path: &PathBuf| files.iter().any(|file| file.path == *path);
        let new: Vec<_> = others.into_iter().filter(|path| !is_known(path)).collect();
        if new.is_empty() {
            return all;
        }
        files.extend(new.into_iter().map(File::new));
    }
}

/// Which file it is, and when it last changed.
type Stamp = (u64, i64, i64);

/// The time also changes with who may read it, and when an older file takes its place. `None`: there is no file, or an
/// empty one: some editors empty it before they write.
fn seen(path: &Path) -> Option<Stamp> {
    let about = fs::metadata(path).ok().filter(|about| about.len() > 0)?;
    Some((about.ino(), about.ctime(), about.ctime_nsec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_each_file_that_was_read_counts() {
        let folder = std::env::temp_dir().join(format!("kea-follow-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let [names, one, two] = ["names", "one", "two"].map(|name| folder.join(name));
        fs::write(&names, "one").unwrap();
        fs::write(&one, "1").unwrap();
        // The first file names the other one.
        let read = |path: &Path| {
            let other = path.with_file_name(fs::read_to_string(path).unwrap_or_default());
            (fs::read_to_string(&other).ok(), vec![other])
        };
        let mut files = vec![File::new(names.clone())];
        let look = |files: &mut Vec<File>| {
            let new = files
                .iter_mut()
                .filter_map(|file| file.is_new().then_some(()));
            (new.count() > 0).then(|| read_all(files, &mut { read }))
        };
        assert_eq!(read_all(&mut files, &mut { read }), Some("1".to_owned()));
        assert_eq!(look(&mut files), None);
        fs::write(&one, "1 again").unwrap();
        assert_eq!(look(&mut files), Some(Some("1 again".to_owned())));
        // One that is not there yet, and then is.
        fs::write(&names, "two").unwrap();
        assert_eq!(look(&mut files), Some(None));
        assert_eq!(look(&mut files), None);
        fs::write(&two, "2").unwrap();
        assert_eq!(look(&mut files), Some(Some("2".to_owned())));
        // The one from before does not count any more, and one that goes counts at the second look.
        fs::write(&one, "3").unwrap();
        assert_eq!(look(&mut files), None);
        fs::remove_file(&two).unwrap();
        assert_eq!([look(&mut files), look(&mut files)], [None, Some(None)]);
        assert_eq!(look(&mut files), None);
        fs::remove_dir_all(&folder).unwrap();
    }
}
