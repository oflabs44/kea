//! The lines of a file around a place, for somebody who has not opened it yet.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Take};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use super::harmless;

/// So many lines come, with the wanted one in the middle. No window shows more of them.
const LINES: u64 = 80;
/// The most characters of a line, and the most bytes that are read of it.
const LONGEST: usize = 240;
/// A line so deep in a file that it takes longer to find has no preview.
const DEEPEST: u64 = 256 << 20;
/// Colours start at the first line of the file when it is so near, in bytes. Without its start, PHP is no PHP, and the
/// script of a Svelte file is text.
const NEAR: u64 = 32 << 10;
/// So many bytes after the lines count too, because a comment can end there.
const AFTER: usize = 8 << 10;
/// Lines with more bytes than this have no colours.
const MOST_COLOURED: u64 = 32 << 10;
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

/// The text that gives the lines of a preview their colours.
pub struct Code {
    pub text: String,
    /// The first line of the preview in it, from 0.
    pub first: usize,
}

impl Code {
    /// The lines of the preview.
    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.text.split('\n').skip(self.first).take(LINES as usize)
    }
}

type Lines = BufReader<Take<File>>;

fn open(file: &Path) -> io::Result<Lines> {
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
    Ok(BufReader::with_capacity(64 << 10, file.take(DEEPEST)))
}

/// Goes to the first line of a preview. Gives its number, from 1, and how many bytes are before it.
fn go_to_first(reader: &mut Lines, line: u64) -> io::Result<(u64, u64)> {
    let first = line.saturating_sub(LINES / 2).max(1);
    let mut before = 0;
    for _ in 1..first {
        // The file ends before the line, which can have any number.
        match reader.skip_until(b'\n')? {
            0 => break,
            bytes => before += bytes as u64,
        }
    }
    Ok((first, before))
}

/// The first bytes of a file.
pub fn start(file: &Path) -> io::Result<Vec<u8>> {
    Ok(open(file)?.fill_buf()?.to_owned())
}

/// `start`: the first bytes.
pub fn is_text(start: &[u8]) -> bool {
    !start.contains(&0)
}

pub fn of(file: &Path, line: u64) -> io::Result<Preview> {
    let mut reader = open(file)?;
    if !is_text(reader.fill_buf()?) {
        return Ok(Preview::Binary);
    }
    let (first, _) = go_to_first(&mut reader, line)?;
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

/// `None`: these lines are too long, or no text.
pub fn code(file: &Path, line: u64) -> io::Result<Option<Code>> {
    let mut reader = open(file)?;
    let (first, before) = go_to_first(&mut reader, line)?;
    let (start, first) = match before <= NEAR {
        true => (0, first as usize - 1),
        false => (before, 0),
    };
    let mut file = reader.into_inner().into_inner();
    file.seek(SeekFrom::Start(start))?;
    let most = before - start + MOST_COLOURED;
    let mut text = Vec::new();
    file.take(most).read_to_end(&mut text)?;
    let mut ends = text.iter().enumerate().filter(|(_, byte)| **byte == b'\n');
    if let Some((end, _)) = ends.nth(first.saturating_add(LINES as usize - 1)) {
        let after = ends.take_while(|(at, _)| at - end < AFTER).last();
        let end = after.map_or(end, |(at, _)| at);
        text.truncate(end);
    } else if text.len() as u64 == most {
        return Ok(None);
    }
    let text = String::from_utf8(text).ok();
    let text = text.filter(|text| !text.contains('\0'));
    Ok(text.map(|text| Code { text, first }))
}

/// Which character of its row in a preview this byte of a line is.
pub fn character(line: &str, byte: usize) -> u32 {
    let byte = line.floor_char_boundary(byte.min(LONGEST * 4));
    row(&line.as_bytes()[..byte]).chars().count() as u32
}

/// The lines of a text that is no file.
pub fn text(text: &str) -> String {
    let rows = text.lines().take(LINES as usize);
    rows.map(|line| row(line.as_bytes()))
        .collect::<Vec<_>>()
        .join("\n")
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
