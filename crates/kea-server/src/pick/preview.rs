//! The lines of a file around a place, for somebody who has not opened it yet.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use super::harmless;

/// So many lines come, with the wanted one in the middle. No window shows more of them.
const LINES: u64 = 80;
/// The most characters of a line, and the most bytes that are read of it.
const LONGEST: usize = 240;
/// A line so deep in a file that it takes longer to find has no preview.
const DEEPEST: u64 = 256 << 20;
/// Where a tab ends.
const TAB: usize = 4;

pub enum Preview {
    Lines {
        /// The number of the first one, from 1.
        first: u64,
        rows: Vec<String>,
    },
    /// There is nothing to read in it.
    Binary,
}

pub fn of(file: &Path, line: u64) -> io::Result<Preview> {
    // It can be a pipe, and nobody writes to it.
    let file = (OpenOptions::new().read(true))
        .custom_flags(libc::O_NONBLOCK)
        .open(file)?;
    if !file
        .metadata()
        .is_ok_and(|file| fs::Metadata::is_file(&file))
    {
        return Err(io::Error::other("it is not a file"));
    }
    let mut reader = BufReader::with_capacity(64 << 10, file.take(DEEPEST));
    if reader.fill_buf()?.contains(&0) {
        return Ok(Preview::Binary);
    }
    let first = line.saturating_sub(LINES / 2).max(1);
    for _ in 1..first {
        // The file ends before the line, which can have any number.
        if reader.skip_until(b'\n')? == 0 {
            break;
        }
    }
    let mut rows = Vec::new();
    let mut bytes = Vec::new();
    while (rows.len() as u64) < LINES {
        bytes.clear();
        // A character has 4 bytes at most.
        (&mut reader)
            .take(LONGEST as u64 * 4)
            .read_until(b'\n', &mut bytes)?;
        if bytes.is_empty() {
            break;
        }
        if bytes.contains(&0) {
            return Ok(Preview::Binary);
        }
        if bytes.last() != Some(&b'\n') {
            reader.skip_until(b'\n')?;
        }
        rows.push(row(bytes.trim_ascii_end()));
    }
    Ok(Preview::Lines { first, rows })
}

fn row(line: &[u8]) -> String {
    let mut row = String::new();
    let mut col = 0;
    for c in String::from_utf8_lossy(line).chars().take(LONGEST) {
        let wide = match c {
            '\t' => TAB - col % TAB,
            _ => 1,
        };
        match c {
            '\t' => row.extend(std::iter::repeat_n(' ', wide)),
            c => row.push(c),
        }
        col += wide;
    }
    harmless(&row)
}
