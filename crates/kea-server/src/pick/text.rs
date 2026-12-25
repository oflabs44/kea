//! The lines that have a text, with the libraries of ripgrep.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};

use super::names::File;
use super::{Stop, harmless, join, lock, path};
use crate::sys;

/// After so many lines, the search stops: nobody reads them all.
const MOST_LINES: usize = 5_000;

/// The most characters of a line, and how many of them can be before the first match.
const MOST_CHARS: usize = 300;
const BEFORE: usize = 60;

/// A file is searched up to the first line that is longer. Without this, each thread keeps the longest line
/// that it saw, such as a packed JavaScript file.
const LONGEST_LINE: usize = 1 << 20;

/// A window gets what a long search found after this time, then after twice as long, and so on up to
/// [`TICK`].
const FIRST_TICK: Duration = Duration::from_millis(10);
const TICK: Duration = Duration::from_millis(80);

/// A line, as somebody sees it.
pub struct Line {
    pub line: u64,
    pub column: u64,
    pub text: String,
    pub marks: Vec<(u32, u32)>,
}

/// The lines that were found, by the place of their file in the list.
#[derive(Default)]
pub struct Lines {
    files: BTreeMap<usize, Vec<Line>>,
    /// Files from here on are left out, because one before them is not done: rows never move once
    /// somebody sees them.
    end: usize,
    pub total: usize,
    pub is_cut: bool,
}

impl Lines {
    pub fn iter(&self) -> impl Iterator<Item = (usize, &Line)> {
        let files = self.files.range(..self.end);
        files.flat_map(|(file, lines)| lines.iter().map(|line| (*file, line)))
    }

    /// Puts the lines of a file to the others, and gives the end of the files that still matter: the
    /// first lines count, and not those that came first.
    fn add(&mut self, file: usize, lines: Vec<Line>) -> usize {
        self.total += lines.len();
        self.files.insert(file, lines);
        while let Some(last) = self.files.last_entry()
            && self.total - last.get().len() >= MOST_LINES
        {
            self.total -= last.remove().len();
        }
        match self.files.last_key_value() {
            Some((last, _)) if self.total >= MOST_LINES => last + 1,
            _ => usize::MAX,
        }
    }
}

/// The first lines that have the text, in the order of the files. `shows` gets what is there while it
/// runs. `None`: nobody wants them any more.
pub fn search(
    files: &[File],
    text: &str,
    stop: &Stop,
    mut shows: impl FnMut(&Lines),
) -> Option<Lines> {
    // Also without a line end, which no line has.
    let matcher = (RegexMatcherBuilder::new().case_smart(true))
        .fixed_strings(true)
        .line_terminator(Some(b'\n'))
        .build(text);
    let Some(matcher) = matcher.ok().filter(|_| !text.trim().is_empty()) else {
        return Some(Lines::default());
    };
    let found = Mutex::new(Lines::default());
    let next = AtomicUsize::new(0);
    let end = AtomicUsize::new(files.len());
    let was_late = AtomicBool::new(false);
    // Each thread is done with all files before this.
    let at: Vec<_> = (0..stop.threads()).map(|_| AtomicUsize::new(0)).collect();
    thread::scope(|scope| {
        let (runs, all_ended) = mpsc::channel::<()>();
        for at in &at {
            let runs = runs.clone();
            let (found, next, end, was_late, matcher) = (&found, &next, &end, &was_late, &matcher);
            scope.spawn(move || {
                sys::be_nice();
                let mut searcher = SearcherBuilder::new()
                    .binary_detection(BinaryDetection::quit(0))
                    .heap_limit(Some(LONGEST_LINE))
                    .build();
                loop {
                    // First, so that no file is without a thread that has it.
                    at.store(next.load(SeqCst), SeqCst);
                    let file = next.fetch_add(1, SeqCst);
                    if file >= end.load(SeqCst) {
                        break;
                    }
                    if stop.is_now() {
                        was_late.store(true, SeqCst);
                        break;
                    }
                    at.store(file, SeqCst);
                    let lines = in_file(&mut searcher, matcher, &path(&files[file].path()), stop);
                    if !lines.is_empty() {
                        end.fetch_min(lock(found).add(file, lines), SeqCst);
                    }
                }
                at.store(usize::MAX, SeqCst);
                drop(runs);
            });
        }
        drop(runs);
        let mut tick = FIRST_TICK;
        while let Err(RecvTimeoutError::Timeout) = all_ended.recv_timeout(tick) {
            tick = TICK.min(tick * 2);
            // Before the lines, so that those of all files before it are there.
            let done = at.iter().map(|at| at.load(SeqCst)).min();
            let mut found = lock(&found);
            found.end = done.unwrap_or(0);
            shows(&found);
        }
    });
    if stop.is_old() {
        return None;
    }
    let mut found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
    found.end = usize::MAX;
    // A search that ends in the middle of a file knows it only from the clock.
    found.is_cut = was_late.into_inner() || stop.is_now() || found.total >= MOST_LINES;
    Some(found)
}

/// A file that went away, or that nobody may read, has no lines.
fn in_file(searcher: &mut Searcher, matcher: &RegexMatcher, path: &Path, stop: &Stop) -> Vec<Line> {
    let mut lines = Found {
        matcher,
        lines: Vec::new(),
    };
    // It can be a pipe by now, and nobody writes to it, or a link to a file outside.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path);
    if let Ok(file) = file {
        // After an error in the middle, the lines before it count.
        let _ = searcher.search_reader(matcher, Reads { file, stop }, &mut lines);
    }
    lines.lines
}

/// A file that ends when the search does, so that a very large one does not hold it up.
struct Reads<'a> {
    file: fs::File,
    stop: &'a Stop<'a>,
}

impl Read for Reads<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self.stop.is_now() {
            true => Err(io::Error::other("the search is over")),
            false => self.file.read(buffer),
        }
    }
}

struct Found<'a> {
    matcher: &'a RegexMatcher,
    lines: Vec<Line>,
}

impl Sink for Found<'_> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, found: &SinkMatch<'_>) -> io::Result<bool> {
        let line = found.line_number().unwrap_or(1);
        self.lines.extend(show(self.matcher, line, found.bytes()));
        Ok(self.lines.len() < MOST_LINES)
    }
}

/// The part of a line around its first match.
fn show(matcher: &RegexMatcher, number: u64, line: &[u8]) -> Option<Line> {
    // The text can end with a space, and the line with it.
    let first = matcher.find(line).ok()??;
    let line = &line[..line.trim_ascii_end().len().max(first.end())];
    let first = first.start();
    let indent = line.len() - line.trim_ascii_start().len();
    let chars = |part: &[u8]| String::from_utf8_lossy(part).chars().count();
    // Without the indent, and without what is far before the match.
    let mut from = indent.min(first);
    if first - from > BEFORE {
        from = first - BEFORE;
        // Not in the middle of a character.
        while from < first && line[from] & 0b1100_0000 == 0b1000_0000 {
            from += 1;
        }
    }
    // A character has 4 bytes at most.
    let shown = &line[from..line.len().min(from + MOST_CHARS * 4)];
    let text: String = String::from_utf8_lossy(shown)
        .chars()
        .take(MOST_CHARS)
        .collect();
    let most = text.chars().count();
    let mut marks = Vec::new();
    let _ = matcher.find_iter(shown, |found| {
        let start = chars(&shown[..found.start()]);
        let end = start + chars(&shown[found.start()..found.end()]);
        for at in start..end.min(most) {
            join(&mut marks, at as u32);
        }
        end < most
    });
    Some(Line {
        line: number,
        column: chars(&line[..first]) as u64 + 1,
        text: harmless(&text),
        marks,
    })
}
