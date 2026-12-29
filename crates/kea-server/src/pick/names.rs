//! The files of a project, and which of their names have the letters of a query. `ignore` lists them, and
//! `frizbee` matches.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use frizbee::k_merge::k_merge_matches_by_score_then_index_asc;
use frizbee::{Config, Match, Matcher, Pattern, Scoring};
use ignore::{WalkBuilder, WalkState};
use kea_protocol::text::Text;

use super::{Listing, Stop, harmless, join, lock, path};

/// More files than any project has. A list of them takes about 100 MB.
const MOST_FILES: usize = 500_000;

/// So many names are matched before the next look if somebody typed on.
const PART: usize = 65_536;

/// A folder of the project that is there.
pub struct Folder {
    given: PathBuf,
    /// Without links, so that two names of one folder are the same.
    real: PathBuf,
    /// What its files have before their names: nothing, or the name of the folder when there are more.
    prefix: String,
}

impl Folder {
    /// Those that are there, and those that are not.
    pub fn find(folders: &[Text]) -> (Vec<Folder>, Vec<Text>) {
        let mut found: Vec<Folder> = Vec::new();
        let mut missing = Vec::new();
        for folder in folders {
            let given = path(folder);
            let real = fs::canonicalize(&given);
            match real.and_then(|real| fs::read_dir(&real).map(|_| real)) {
                Ok(real) if found.iter().any(|other| other.real == real) => {}
                Ok(real) => {
                    let name = given.file_name().unwrap_or_default().to_string_lossy();
                    let prefix = match folders.len() {
                        1 => String::new(),
                        _ => format!("{}/", harmless(&name)),
                    };
                    found.push(Folder {
                        given,
                        real,
                        prefix,
                    });
                }
                Err(_) => missing.push(folder.clone()),
            }
        }
        (found, missing)
    }
}

/// A file as the list has it.
pub struct Listed {
    /// Which folder.
    folder: usize,
    name: String,
    /// The path in the folder, when `name` does not say it exactly.
    exact: Option<OsString>,
}

/// Every file below the folders, and not below the `hidden` ones, in no order. A file that a link leads to is not
/// one, so no circle holds this up.
pub fn list(
    folders: &[Folder],
    hidden: &[PathBuf],
    all: bool,
    threads: usize,
    stops: impl Fn() -> bool + Sync,
    found: &Mutex<Vec<Listed>>,
) -> Listing {
    let count = std::sync::atomic::AtomicUsize::new(0);
    let is_cut = AtomicBool::new(false);
    for (at, folder) in folders.iter().enumerate() {
        let mut walk = WalkBuilder::new(&folder.real);
        // One folder can be in another. Then its files come from itself.
        // A hidden one has the name that its project gave it, and nobody asks its disk for another one.
        let hidden = hidden.iter().map(|other| {
            let below = other.strip_prefix(&folder.given);
            below.map_or_else(|_| other.clone(), |below| folder.real.join(below))
        });
        let others: Vec<_> = (folders.iter().map(|other| other.real.clone()))
            .chain(hidden)
            .filter(|other| *other != folder.real)
            .collect();
        walk.standard_filters(!all)
            .threads(threads)
            .filter_entry(move |entry| {
                entry.file_name() != ".git" && !others.iter().any(|other| other == entry.path())
            });
        walk.build_parallel().run(|| {
            Box::new(|entry| {
                if stops() || count.load(Relaxed) >= MOST_FILES {
                    is_cut.store(true, Relaxed);
                    return WalkState::Quit;
                }
                // An error is a folder that nobody may read, or that went away.
                if let Ok(entry) = entry
                    && entry.file_type().is_some_and(|kind| kind.is_file())
                    && let Ok(below) = entry.path().strip_prefix(&folder.real)
                {
                    count.fetch_add(1, Relaxed);
                    let listed = Listed::new(at, folder, below);
                    lock(found).push(listed);
                }
                WalkState::Continue
            })
        });
    }
    match is_cut.into_inner() {
        true => Listing::Cut,
        false => Listing::Done,
    }
}

impl Listed {
    fn new(at: usize, folder: &Folder, below: &Path) -> Listed {
        let shown = harmless(&below.to_string_lossy());
        let is_exact = shown.as_bytes() == below.as_os_str().as_bytes();
        Listed {
            folder: at,
            name: format!("{}{shown}", folder.prefix),
            exact: (!is_exact).then(|| below.as_os_str().to_owned()),
        }
    }
}

/// A file in the order of the list.
pub struct File<'a> {
    folder: &'a Folder,
    /// The place among the open files, or the highest number.
    open: usize,
    pub name: String,
    exact: Option<OsString>,
}

impl AsRef<str> for File<'_> {
    fn as_ref(&self) -> &str {
        &self.name
    }
}

impl File<'_> {
    /// By the name of the folder that the project has.
    pub fn path(&self) -> Text {
        let path = match &self.exact {
            Some(exact) => self.folder.given.join(exact),
            None => (self.folder.given).join(&self.name[self.folder.prefix.len()..]),
        };
        path.into_os_string().into()
    }
}

/// The list in its order: the open files first, and then the shortest names. The order breaks a tie
/// between two names that match as well.
pub struct List<'a> {
    folders: &'a [Folder],
    open: HashMap<(usize, String), usize>,
    pub files: Vec<File<'a>>,
}

impl<'a> List<'a> {
    pub fn new(folders: &'a [Folder], open_files: &[Text]) -> List<'a> {
        let mut open = HashMap::new();
        for (place, file) in open_files.iter().enumerate() {
            let file = path(file);
            // One of another project can be on a disk that does not answer, so nobody asks that disk.
            let is_here =
                |folder: &Folder| file.starts_with(&folder.given) || file.starts_with(&folder.real);
            if !folders.iter().any(is_here) {
                continue;
            }
            let file = fs::canonicalize(&file).unwrap_or(file);
            for (at, folder) in folders.iter().enumerate() {
                if let Ok(below) = file.strip_prefix(&folder.real) {
                    let name = Listed::new(at, folder, below).name;
                    open.entry((at, name)).or_insert(place);
                }
            }
        }
        List {
            folders,
            open,
            files: Vec::new(),
        }
    }

    /// Whether there was something to add.
    pub fn add(&mut self, new: Vec<Listed>) -> bool {
        let is_new = !new.is_empty();
        self.files.extend(new.into_iter().map(|listed| {
            let Listed {
                folder,
                name,
                exact,
            } = listed;
            // Without a search for each file when nothing is open.
            let (name, open) = match self.open.is_empty() {
                true => (name, None),
                false => {
                    let key = (folder, name);
                    let open = self.open.get(&key).copied();
                    (key.1, open)
                }
            };
            File {
                folder: &self.folders[folder],
                open: open.unwrap_or(usize::MAX),
                name,
                exact,
            }
        }));
        if is_new {
            // The part from before is in order already, and this sort makes use of it.
            (self.files).sort_by(|a, b| {
                let key = |file: &File| (file.open, file.name.len());
                key(a).cmp(&key(b)).then_with(|| a.name.cmp(&b.name))
            });
        }
        is_new
    }
}

/// What to look for: words with a space between them, each with one typing error for every four
/// letters. As in fzf, `'word` is exact, `^` and `$` are the start and the end, and `!` is "not".
fn matcher(query: &str) -> Matcher {
    let words: Vec<_> = Pattern::parse_query(query)
        .into_iter()
        .map(|word| {
            let errors = word.needle.chars().count() / 4;
            word.max_typos(Some(errors as u16))
        })
        .collect();
    Matcher::from_patterns(&words, &config())
}

fn config() -> Config {
    // Without this, `readme` finds `read-image.spec.ts` before `README.md`.
    let scoring = Scoring {
        matching_case_bonus: 0,
        ..Scoring::default()
    };
    Config::default().scoring(scoring)
}

/// These points go to a file whose own name has the last word, when the folder that it is in has the others at least:
/// `timeline next` means `timeline-next.css`, and not each file in a folder with that name. They are fewer than one
/// letter has, so they decide only between names that match about as well.
const OWN_NAME: u16 = 6;

/// Finds the files that get [`OWN_NAME`].
pub struct Own {
    words: Matcher,
    last: Matcher,
}

impl Own {
    /// `None`: nothing is typed, or a word to leave out.
    pub fn of(query: &str) -> Option<Own> {
        let last = Pattern::parse_query(query).pop()?;
        let is_name = !last.negated && !last.needle.is_empty();
        // Letter for letter: else `terminla` is in `terminal-landscape`.
        let last = Pattern::parse_query(&format!("'{}", last.needle));
        is_name.then(|| Own {
            words: matcher(query),
            last: Matcher::from_patterns(&last, &config()),
        })
    }

    fn give_points<T: AsRef<str>>(&mut self, files: &[T], found: &mut [Match], threads: usize) {
        let near = |one: &Match| end_of(files[one.index as usize].as_ref(), 2);
        let near: Vec<_> = found.iter().map(near).collect();
        let near = self.words.match_list_parallel(&near, threads);
        let own = |one: &Match| end_of(files[found[one.index as usize].index as usize].as_ref(), 1);
        let own: Vec<_> = near.iter().map(own).collect();
        for one in self.last.match_list_parallel(&own, threads) {
            found[near[one.index as usize].index as usize].score += OWN_NAME;
        }
        found.sort_unstable_by_key(|one| (Reverse(one.score), one.index));
    }
}

/// The last parts of a path.
fn end_of(name: &str, parts: usize) -> &str {
    let mut ends = name.rmatch_indices('/');
    ends.nth(parts - 1).map_or(name, |(at, _)| &name[at + 1..])
}

/// All that match, the best first. `own`: for the names of files. `None`: nobody wants them any more.
pub fn search<T: AsRef<str> + Sync>(
    files: &[T],
    query: &str,
    mut own: Option<Own>,
    stop: &Stop,
) -> Option<Vec<Match>> {
    let mut matcher = matcher(query);
    let mut parts = Vec::new();
    for (at, part) in files.chunks(PART).enumerate() {
        if stop.is_old() {
            return None;
        }
        let mut found = matcher.match_list_parallel(part, stop.threads());
        if let Some(own) = &mut own {
            own.give_points(part, &mut found, stop.threads());
        }
        for one in &mut found {
            one.index += (at * PART) as u32;
        }
        parts.push(found);
    }
    Some(k_merge_matches_by_score_then_index_asc(parts))
}

/// Finds the letters that matched, for the few rows that somebody sees.
pub struct Marks(Matcher);

impl Marks {
    pub fn of(query: &str) -> Marks {
        Marks(matcher(query))
    }

    pub fn in_name(&mut self, name: &str) -> Vec<(u32, u32)> {
        let found = self.0.match_one_indices(name, 0);
        let mut bytes = found.map_or(Vec::new(), |found| found.indices);
        bytes.sort_unstable();
        let mut marks = Vec::new();
        for (at, (from, c)) in name.char_indices().enumerate() {
            let own = from as u32..(from + c.len_utf8()) as u32;
            let next = bytes.partition_point(|byte| *byte < own.start);
            if bytes.get(next).is_some_and(|byte| own.contains(byte)) {
                join(&mut marks, at as u32);
            }
        }
        marks
    }
}
