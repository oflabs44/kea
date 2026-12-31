//! Links in a text, for a click with the key held: Cmd on a Mac, Ctrl elsewhere. Which there are, and what may open.
//!
//! The text of a terminal is from others. So only an address of a page or of mail opens, or a file that is no program. The
//! server that has a file says what it is: a text opens in an editor there, an image large over this window, and all else
//! with the default app of the system.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use kea_client::{Content, LinkIs, PaneId, Task, Text};
use rune::{Cursor, Drag, El, Link, LinkPaint, Mods, Phase, PointerButton, Tx, el};
use serde_json::{Map, Value, json};

use crate::draw::rgb;
use crate::footer::{self, Reports};
use crate::link::{Gets, Got, plain};
use crate::machine::{At, HERE, On};
use crate::order::To;
use crate::running::What;
use crate::team;
use crate::theme::Theme;
use crate::view::Where;
use crate::window::{LINKS, Window};

/// Whether a path in the text of an editor is a link. Neovim jumps to what it names with Ctrl+click, and on a Mac it
/// never gets Cmd.
const PATHS_IN_EDITORS: bool = cfg!(target_os = "macos");

/// What opens in the browser and in the mail program. The rest of what looks like one can start a program.
const ADDRESSES: [&str; 3] = ["https://", "http://", "mailto:"];

const FILE: &str = "file://";

/// Not in an address, though the standard allows one of them: `'` is mostly around it.
const AROUND: &str = "<>\"'`{}|\\^";

/// These begin and end a path, besides blanks.
const BETWEEN_PATHS: &str = "<>\"'`|";

/// Where a path can begin or end when all of it is no file: `(src/main.rs)`, `--file=a.txt`.
const IN_PATHS: &str = "()[]{},;=";

/// More words than this are not one name of a file.
const WORDS: usize = 10;

/// A press that moves less than this, in points, is a click.
const CLICK: f32 = 4.0;

/// More than a frame, in seconds.
const SOON: f64 = 0.03;

/// So many characters of a target show beside the mouse.
const SEEN: usize = 100;

/// A longer text is no text that somebody reads.
const LONG: usize = 32 << 10;

/// These run something when they open, or install it. All others go by what is in them: see [`is_program`].
const PROGRAMS: &[&str] = &[
    // Linux.
    "appimage",
    "deb",
    "desktop",
    "flatpak",
    "flatpakref",
    "flatpakrepo",
    "kdelnk",
    "rpm",
    "run",
    "snap",
    // Mac.
    "action",
    "afploc",
    "app",
    "appex",
    "applescript",
    "bundle",
    "command",
    "dmg",
    "fileloc",
    "ftploc",
    "inetloc",
    "kext",
    "mobileconfig",
    "mpkg",
    "osax",
    "pkg",
    "plugin",
    "prefpane",
    "qlgenerator",
    "saver",
    "scpt",
    "scptd",
    "service",
    "shortcut",
    "terminal",
    "tool",
    "vncloc",
    "webloc",
    "wflow",
    "workflow",
    "xip",
    "xpc",
    // The image of a disk, and what a browser or an editor installs.
    "crx",
    "img",
    "iso",
    "sparsebundle",
    "sparseimage",
    "vsix",
    "xpi",
    // Windows, where Wine runs them, and Java.
    "bat",
    "chm",
    "cmd",
    "com",
    "exe",
    "hta",
    "jar",
    "jnlp",
    "lnk",
    "msi",
    "msp",
    "pif",
    "ps1",
    "reg",
    "scr",
    "url",
    "vbe",
    "vbs",
    "wsf",
    "wsh",
    // Shells.
    "bash",
    "csh",
    "fish",
    "ksh",
    "pl",
    "sh",
    "zsh",
];

/// Of another computer, only these open here, as a copy. The apps for them run nothing from a file without a question.
const DOCUMENTS: &[&str] = &[
    "docx", "epub", "key", "numbers", "odp", "ods", "odt", "pages", "pdf", "pptx", "rtf", "xlsx",
];

/// The app that Python installs on a Mac runs these.
const PYTHON: &[&str] = &["py", "pyc", "pyw"];

/// The key of a link is held, and nothing else with it.
pub fn is_key(held: Mods) -> bool {
    held.cmd && !held.shift && !held.alt
}

/// The key of a link, over the whole window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Held {
    #[default]
    No,
    /// Until then, the texts have their links but no line for the one under the mouse. Rune knows which one that is only
    /// after it drew them, and draws a text again only when it changed.
    New(f64),
    Yes,
}

/// The key and the mouse over one pane.
#[derive(Default)]
pub struct Hand {
    /// While the key is held.
    pub base: Option<Base>,
    /// Where the mouse is, in points from the corner of the pane.
    pub at: Option<(f32, f32)>,
}

impl Hand {
    pub fn looks(&self) -> Option<(&Base, (f32, f32))> {
        self.base.as_ref().zip(self.at)
    }
}

/// A character of a grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Letter {
    pub row: i64,
    pub col: u16,
    pub text: String,
}

/// The link under the mouse, in a grid.
#[derive(Debug, PartialEq)]
pub struct Shown {
    pub target: String,
    /// The columns that it has in each of its rows.
    rows: Vec<(i64, Range<u16>)>,
    /// Its text says something else.
    is_other: bool,
}

impl Shown {
    pub fn new(letters: &[Letter], target: String) -> Shown {
        let rows = letters.chunk_by(|a, b| a.row == b.row);
        let rows = rows.map(|row| (row[0].row, row[0].col..row[row.len() - 1].col + 1));
        let says: String = letters.iter().map(|letter| &letter.text[..]).collect();
        Shown {
            is_other: says.trim() != target,
            rows: rows.collect(),
            target,
        }
    }

    /// The one in the text of a line that has this letter.
    pub fn find(line: &[Letter], nth: usize, base: &Base) -> Option<Shown> {
        let mut text = String::new();
        let mut starts = Vec::with_capacity(line.len());
        for letter in line {
            starts.push(text.len());
            text += &letter.text;
        }
        let at = *starts.get(nth)?;
        let mut found = find(&text, base).into_iter();
        let found = found.find(|found| found.at.contains(&at))?;
        let nth_of = |byte| starts.partition_point(|start| *start < byte);
        let own = &line[nth_of(found.at.start)..nth_of(found.at.end)];
        Some(Shown {
            // It is what one sees.
            is_other: false,
            ..Shown::new(own, found.target)
        })
    }

    /// Whether the text of an editor has it as a link.
    pub fn is_in_editors(&self) -> bool {
        PATHS_IN_EDITORS || is_address(&self.target)
    }

    /// A line under it, and what makes the mouse a hand. `from`: where the row 0 is.
    pub fn view(self, (w, h): (f32, f32), from: (f32, f32), theme: &Theme) -> Vec<El> {
        let rows = self.rows.into_iter().map(|(row, cols)| {
            let width = f32::from(cols.end - cols.start) * w;
            let line = el().absolute(0.0, h - 2.0).size(width, 1.0);
            let place = el().absolute(from.0 + f32::from(cols.start) * w, from.1 + row as f32 * h);
            let place = place.size(width, h).cursor(Cursor::Pointer);
            let place = place.child(line.fill(rgb(theme.active)));
            match self.is_other {
                // At once: a quick click must not open what nobody saw.
                true => place.help(seen(&self.target)).help_delay(0.0),
                false => place,
            }
        });
        rows.collect()
    }
}

/// Not all of a long one. The end of the name of the computer is always in it, because that is where an address goes.
fn seen(target: &str) -> String {
    let cut = |text: &str| text.char_indices().nth(SEEN).map(|(end, _)| end);
    let Some(end) = cut(target) else {
        return target.to_owned();
    };
    let web = ADDRESSES[..2].iter().find(|start| starts(target, start));
    let begin = web.map_or(0, |start| start.len());
    let host = target[begin..].find(['/', '?', '#', '\\']);
    let host = &target[..host.map_or(target.len(), |len| begin + len)];
    if web.is_some() && cut(host).is_some() {
        let start = host.char_indices().rev().nth(SEEN - 1);
        return format!("…{}…", &host[start.map_or(0, |(at, _)| at)..]);
    }
    format!("{}…", &target[..end])
}

/// The link that the button went down on.
#[derive(Debug, Clone)]
pub struct Pressed {
    target: String,
    base: Base,
}

/// What words count as a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Words {
    /// All that are the name of a file: nobody else wants this click.
    All,
    /// Only those with a `/` or a `.` in them. The program or the editor has its own use for the others.
    Paths,
}

/// Where a text is, for the links in it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Base {
    pub machine: At,
    /// A file opens beside this pane. `None`: the text is in none.
    pub pane: Option<PaneId>,
    /// The name of the computer where the shell of the pane went, over SSH.
    pub away: Option<String>,
    /// A path can be from each of these.
    pub folders: Vec<PathBuf>,
    pub home: Option<PathBuf>,
    pub words: Words,
    /// Of the link under the mouse, in a text: see [`Held::New`].
    pub has_line: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The bytes of the text.
    pub at: Range<usize>,
    /// An address, or a path with the line that stands behind it. Here it is a whole one.
    pub target: String,
}

impl Base {
    fn is_here(&self) -> bool {
        self.machine == HERE && self.away.is_none()
    }

    /// Where a link of a page goes: an address, or a file with a part of it.
    fn named(&self, url: &str) -> Option<String> {
        if is_address(url) {
            return Some(url.to_owned());
        }
        let path = url.split(['#', '?']).next().unwrap_or_default();
        let path = footer::decoded(path)?;
        word_of(&path, &(0..path.len()), self).map(|(_, target)| target)
    }

    /// The whole path, when there is such a file. Of another computer nobody knows it, so there it only looks like one.
    fn path(&self, says: &str) -> Option<String> {
        if !says.contains(char::is_alphanumeric) || says.contains(char::is_control) {
            return None;
        }
        let own = says.strip_prefix("~/");
        let is_whole = own.is_some() || says.starts_with('/');
        if self.words == Words::Paths && !is_whole && !says.contains(['/', '.']) {
            return None;
        }
        if !self.is_here() {
            let begins = is_whole || says.starts_with("./") || says.starts_with("../");
            let (folder, name) = says.rsplit_once('/').unwrap_or(("", says));
            let end = name.rsplit_once('.').map_or("", |(_, end)| end);
            // `ls` has names without a folder. A program with the mouse can have its own use for `cart.total`.
            let is_file = match folder.is_empty() {
                false => !end.is_empty(),
                true => self.words == Words::All && is_ending(end),
            };
            return (begins || is_file).then(|| says.to_owned());
        }
        let is_there = |path: &PathBuf| fs::metadata(path).is_ok();
        let path = match own {
            Some(own) => Some(self.home.as_ref()?.join(own)).filter(is_there),
            None if is_whole => Some(PathBuf::from(says)).filter(is_there),
            None => self
                .folders
                .iter()
                .map(|folder| folder.join(says))
                .find(is_there),
        };
        path?.into_os_string().into_string().ok()
    }
}

/// Such as `rs` or `mp4`, and not the end of `1.5` or `run.sh:2`.
fn is_ending(end: &str) -> bool {
    end.starts_with(|c: char| c.is_ascii_alphabetic())
        && end.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// All links in a text of one line or more.
pub fn find(text: &str, base: &Base) -> Vec<Found> {
    let mut all = Vec::new();
    if text.len() > LONG {
        return all;
    }
    let mut begin = 0;
    for line in text.split_inclusive('\n') {
        addresses(line, begin, &mut all);
        // What is between the addresses.
        let mut from = begin;
        let own: Vec<_> = (all.iter())
            .filter(|found| found.at.start >= begin)
            .map(|found| found.at.clone())
            .collect();
        for at in own {
            paths(&text[from..at.start], from, base, &mut all);
            from = at.end;
        }
        begin += line.len();
        paths(&text[from..begin], from, base, &mut all);
    }
    all
}

fn starts(text: &str, with: &str) -> bool {
    (text.get(..with.len())).is_some_and(|start| start.eq_ignore_ascii_case(with))
}

pub fn is_address(target: &str) -> bool {
    ADDRESSES.iter().any(|start| starts(target, start))
}

fn addresses(line: &str, begin: usize, all: &mut Vec<Found>) {
    let mut from = 0;
    while let Some(next) = line[from..].find(':') {
        let colon = from + next;
        from = colon + 1;
        let letters = line[..colon].bytes().rev();
        let start = colon - letters.take_while(u8::is_ascii_alphanumeric).count();
        let own = &line[start..];
        let Some(scheme) = ADDRESSES.iter().find(|scheme| starts(own, scheme)) else {
            continue;
        };
        let is_in = |c: char| match c.is_ascii() {
            true => c.is_ascii_graphic() && !AROUND.contains(c),
            false => c.is_alphanumeric(),
        };
        let end = own.find(|c| !is_in(c)).unwrap_or(own.len());
        // A program cut the rest of it.
        let is_cut = own[end..].starts_with('…');
        let own = trimmed(&own[..end]);
        let rest = &own[scheme.len().min(own.len())..];
        let is_whole = match *scheme {
            "mailto:" => rest.contains('@'),
            _ => rest.starts_with(|c: char| c.is_alphanumeric() || c == '['),
        };
        if is_whole && !is_cut {
            let at = begin + start..begin + start + own.len();
            from = start + own.len();
            let target = own.to_owned();
            all.push(Found { at, target });
        }
    }
}

/// Without what belongs to the sentence around it: a full stop, or a bracket that does not begin in it.
fn trimmed(mut own: &str) -> &str {
    while let Some(last) = own.chars().next_back() {
        let begins = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '*' => None,
            ')' => Some('('),
            ']' => Some('['),
            _ => break,
        };
        if let Some(begins) = begins
            && own.matches(begins).count() >= own.matches(last).count()
        {
            break;
        }
        own = &own[..own.len() - last.len_utf8()];
    }
    own
}

/// Files that are in this part of a line.
fn paths(part: &str, begin: usize, base: &Base, all: &mut Vec<Found>) {
    let mut add = |at: Range<usize>, target| {
        let at = begin + at.start..begin + at.end;
        all.push(Found { at, target });
        at_end(begin, all)
    };
    let mut from = 0;
    while let Some(start) = part[from..].find(|c| !is_between(c)).map(|at| from + at) {
        let quote = part[..start].chars().next_back();
        // A name in quotes can have blanks.
        if let Some(quote) = quote.filter(|c| matches!(c, '\'' | '"' | '`'))
            && let Some(len) = part[start..].find(quote)
            && let Some(target) = base.path(&part[start..start + len])
        {
            from = add(start..start + len, target);
            continue;
        }
        let end = part[start..].find(is_between);
        let end = end.map_or(part.len(), |len| start + len);
        let word = start..end;
        if let Some((at, target)) =
            with_blanks(part, &word, base).or_else(|| word_of(part, &word, base))
        {
            from = add(at, target).max(end);
            continue;
        }
        let mut piece = start;
        for own in part[word].split_inclusive(|c| IN_PATHS.contains(c)) {
            let whole = own.trim_end_matches(|c| IN_PATHS.contains(c));
            if let Some((at, target)) = word_of(part, &(piece..piece + whole.len()), base) {
                add(at, target);
            }
            piece += own.len();
        }
        from = end;
    }
}

/// Where the last one ends, in the part that begins there.
fn at_end(begin: usize, all: &[Found]) -> usize {
    all.last().map_or(0, |found| found.at.end - begin)
}

fn is_between(c: char) -> bool {
    c.is_whitespace() || BETWEEN_PATHS.contains(c)
}

/// A whole path with blanks in its name, as the picture of a screen on a Mac has it. The longest one that there is.
fn with_blanks(part: &str, word: &Range<usize>, base: &Base) -> Option<(Range<usize>, String)> {
    let own = &part[word.start..];
    if !base.is_here() || !(own.starts_with('/') || own.starts_with("~/")) {
        return None;
    }
    let line = own.find(|c| BETWEEN_PATHS.contains(c)).unwrap_or(own.len());
    let blanks = own[..line].match_indices(' ').map(|(at, _)| at);
    let ends: Vec<_> = blanks.chain([line]).skip(1).take(WORDS).collect();
    ends.into_iter().rev().find_map(|end| {
        let at = word.start..word.start + end;
        (!own[..end].ends_with(' ')).then(|| word_of(part, &at, base))?
    })
}

/// The file in this word: as it is, or without what is around it. The line behind it stays with it.
fn word_of(part: &str, word: &Range<usize>, base: &Base) -> Option<(Range<usize>, String)> {
    let whole = &part[word.clone()];
    if let Some(target) = base.path(whole) {
        return Some((word.clone(), target));
    }
    let own = whole.trim_start_matches(['(', '[', '{', '*']);
    let start = word.start + whole.len() - own.len();
    let own = trimmed(own);
    let mut path = own;
    // `:20`, or `:20:5`.
    for _ in 0..3 {
        if let Some(target) = base.path(path) {
            return Some((start..start + own.len(), target + &own[path.len()..]));
        }
        let (before, number) = path.rsplit_once(':')?;
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        path = before;
    }
    None
}

/// How the default app of the system gets a file.
#[derive(Debug, PartialEq)]
pub enum Opens {
    /// A file or a folder, in the app of the system for it.
    Path(PathBuf),
    /// The folder that has it.
    Around(PathBuf),
}

/// The computer in `file://<host>/<path>`.
fn host_of(reported: &str) -> &str {
    let own = reported.strip_prefix(FILE).unwrap_or_default();
    footer::short(own.split('/').next().unwrap_or_default())
}

/// The path in a target that is no address, for the server of the computer with these names.
fn path_in(target: &str, hosts: &[String]) -> Result<String, String> {
    if target.contains(char::is_control) {
        return Err("This link has characters that no link has.".to_owned());
    }
    if !starts(target, FILE) {
        // Such as `vscode://…`. What this window made of a text is always a path.
        return match target.contains("://") {
            true => Err("Kea opens pages, mail, and files, and no other link.".to_owned()),
            false => Ok(target.to_owned()),
        };
    }
    let own = format!("{FILE}{}", &target[FILE.len()..]);
    match footer::here(&own, hosts) {
        Reports::Here(path) => Ok(path),
        Reports::Nothing => Err("This link is not whole.".to_owned()),
        Reports::Elsewhere => Err(is_on(host_of(&own))),
    }
}

fn is_on(name: &str) -> String {
    format!("This file is on {name}, and not on this computer.")
}

/// What the default app gets of a file of this computer.
pub fn opens(path: &Path) -> Result<Opens, String> {
    // What it leads to counts, and not the name of a link to it.
    let path = fs::canonicalize(path).map_err(|_| format!("There is no {}.", path.display()))?;
    Ok(match is_program(&path) {
        true => Opens::Around(path),
        false => Opens::Path(path),
    })
}

fn is_document(path: &Path) -> bool {
    let end = path.extension().and_then(|end| end.to_str());
    end.is_some_and(|end| DOCUMENTS.contains(&&end.to_ascii_lowercase()[..]))
}

/// Puts a file of another computer into a new folder that only this person can read. It stays there while its app has it,
/// and the system clears it. Nobody can write to it: what one changes in a copy would be lost.
pub fn keep_copy(name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    static COPIES: AtomicU64 = AtomicU64::new(0);
    let nth = COPIES.fetch_add(1, Ordering::Relaxed);
    let since = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    let own = format!("kea-{}-{}-{nth}", std::process::id(), since.as_millis());
    let folder = std::env::temp_dir().join(own);
    // One that is there already is an error.
    DirBuilder::new().mode(0o700).create(&folder)?;
    let path = folder.join(name);
    let mut file = OpenOptions::new();
    let mut file = file.write(true).create_new(true).mode(0o400).open(&path)?;
    file.write_all(bytes)?;
    Ok(path)
}

/// Whether to open it could run something. What nobody can read counts as one.
fn is_program(path: &Path) -> bool {
    let end = path.extension().and_then(|end| end.to_str());
    let end = end.unwrap_or_default().to_ascii_lowercase();
    if PROGRAMS.contains(&&end[..]) || (cfg!(target_os = "macos") && PYTHON.contains(&&end[..])) {
        return true;
    }
    let Ok(about) = fs::metadata(path) else {
        return true;
    };
    if about.is_dir() {
        // On a Mac, some folders are apps, whatever their name.
        return path.join("Contents/MacOS").is_dir();
    }
    use std::os::unix::fs::PermissionsExt;
    if !about.is_file() || about.permissions().mode() & 0o111 != 0 {
        return true;
    }
    let mut start = Vec::new();
    let read = File::open(path).and_then(|file| file.take(64).read_to_end(&mut start));
    let is_binary = [
        &b"\x7fELF"[..],
        b"\xcf\xfa\xed\xfe",
        b"\xce\xfa\xed\xfe",
        b"\xca\xfe\xba\xbe",
        b"MZ",
        b"#!",
        // A Finder alias of a Mac: to open it opens what it leads to, also an app.
        b"book\0\0\0\0mark",
    ];
    // Linux knows one also without the end of its name, and behind a few blanks or a comment.
    let entry = b"Desktop Entry]";
    read.is_err()
        || is_binary.iter().any(|with| start.starts_with(with))
        || start.windows(entry.len()).any(|part| part == entry)
}

/// The portal of Linux, which Rune asks, lets the person choose when a file has more than one app, also with a default.
#[cfg(target_os = "linux")]
fn open_path(path: PathBuf, _: &mut Tx) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut command = Command::new("xdg-open");
    command.arg(path).stdin(Stdio::null());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut opens = command.spawn().map_err(|e| format!("xdg-open: {e}"))?;
    // It can last as long as the app.
    std::thread::spawn(move || opens.wait());
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn open_path(path: PathBuf, tx: &mut Tx) -> Result<(), String> {
    tx.open_path(path).map_err(|why| why.to_string())
}

/// The links in a text of the window, while the key is held. `own`: those that it has already. `quiet`: those that work
/// only now.
pub fn mark<'a>(
    mut says: El,
    text: &str,
    own: &[(Range<usize>, String)],
    quiet: impl Iterator<Item = &'a (Range<usize>, String)>,
    base: &Base,
    theme: &Theme,
) -> El {
    let mut paint = LinkPaint::new();
    if base.has_line {
        paint = paint.underline(rgb(theme.active));
    }
    let mut taken: Vec<_> = own.iter().map(|(at, _)| at.clone()).collect();
    for (at, url) in quiet {
        if let Some(target) = base.named(url) {
            let link = Link::new(at.clone(), target.clone());
            says = says.link(link.help(seen(&target)).hover(paint));
            taken.push(at.clone());
        }
    }
    for Found { at, target } in find(text, base) {
        let is_free = |own: &Range<usize>| own.end <= at.start || at.end <= own.start;
        if taken.iter().all(is_free) {
            says = says.link(Link::new(at, target).hover(paint));
        }
    }
    let base = base.clone();
    says.on_link(move |s: &mut Window, target, tx: &mut Tx| s.open_target(&base, target, tx))
}

fn path_of(own: &Text) -> PathBuf {
    PathBuf::from(OsString::from(own.clone()))
}

impl Window {
    /// The keys that are held changed.
    pub fn holds(&mut self, held: Mods, tx: &mut Tx) {
        let is_held = is_key(held);
        if is_held == (self.holds_link != Held::No) {
            return tx.live_only();
        }
        self.holds_link = match is_held {
            true => {
                let until = tx.clock() + SOON;
                tx.wake_at_key(LINKS, until);
                Held::New(until)
            }
            false => Held::No,
        };
        self.give_bases();
    }

    /// Whether the links get their line now.
    pub fn draws_links(&mut self, now: f64) -> bool {
        let is_time = matches!(self.holds_link, Held::New(until) if now >= until);
        if is_time {
            self.holds_link = Held::Yes;
            self.give_bases();
        }
        is_time
    }

    fn give_bases(&mut self) {
        let is_held = self.holds_link != Held::No;
        let bases = self.running.iter().map(|one| self.links_of(one.id));
        let bases: Vec<_> = bases.map(|base| base.filter(|_| is_held)).collect();
        for (running, base) in self.running.iter_mut().zip(bases) {
            running.links().base = base;
        }
        let bases = self.views.iter().map(|view| match view.id.id {
            Where::Pane(pane) => self.links_of(view.id.machine.on(pane)),
            Where::Page(..) => Some(self.base(view.id.machine, None, Vec::new())),
        });
        let bases: Vec<_> = bases.map(|base| base.filter(|_| is_held)).collect();
        for (view, base) in self.views.iter_mut().zip(bases) {
            view.links = base;
        }
    }

    fn base(&self, machine: At, pane: Option<PaneId>, folders: Vec<PathBuf>) -> Base {
        Base {
            machine,
            pane,
            away: None,
            folders,
            home: self.home_of(machine),
            words: Words::Paths,
            has_line: self.holds_link == Held::Yes,
        }
    }

    /// Of a pane that shows.
    fn links_of(&self, id: On<PaneId>) -> Option<Base> {
        let pane = self.shown_pane(id)?;
        let mut base = self.base(id.machine, Some(id.id), vec![path_of(&pane.folder)]);
        if let Content::Editor(editor) = &pane.content {
            let file = path_of(&editor.file);
            let near = file.parent().map(Path::to_owned);
            let root = editor.root.as_ref().map(path_of);
            base.folders = near.into_iter().chain(root).collect();
        }
        let running = self.running.iter().find(|running| running.id == id);
        if let Some(What::Terminal(terminal)) = running.map(|running| &running.what) {
            match footer::here(terminal.folder(), &self.machines[id.machine.0].hosts) {
                Reports::Here(folder) => base.folders = vec![folder.into()],
                Reports::Nothing => {}
                Reports::Elsewhere => base.away = Some(host_of(terminal.folder()).to_owned()),
            }
            if !terminal.gives_mouse(false) {
                base.words = Words::All;
            }
        }
        Some(base)
    }

    /// Of what somebody wrote about a task, while the key is held. A path there is mostly from the folder of who does it.
    pub fn links_of_task(&self, id: On<u64>, task: &Task) -> Option<Base> {
        if self.holds_link == Held::No {
            return None;
        }
        let doer = team::doer(&self.machines, id.machine, task);
        let machine = doer.map_or(id.machine, |doer| doer.machine);
        let work = self.machines[machine.0].server.last();
        let projects = work.into_iter().flat_map(|work| &work.projects);
        let mut folders = Vec::new();
        for project in projects {
            let mut panes = project.panes();
            let pane = panes.find(|pane| doer.is_some_and(|doer| doer.id == pane.id));
            folders.extend(pane.map(|pane| path_of(&pane.folder)));
            if machine == id.machine && project.id == task.project {
                folders.extend(project.folders.iter().map(path_of));
            }
        }
        let pane = doer.map(|doer| doer.id);
        Some(self.base(machine, pane, folders))
    }

    /// The button, when it went down on a link with its key held. False: it is for somebody else.
    pub fn follows(&mut self, pane: On<PaneId>, drag: &Drag, tx: &mut Tx) -> bool {
        if drag.phase == Phase::Down {
            self.on_link = None;
            if tx.button() != PointerButton::Primary || !is_key(tx.mods()) {
                return false;
            }
            let running = self.running.iter_mut().find(|running| running.id == pane);
            let link = running.and_then(|running| {
                running.links().at = Some((drag.x, drag.y));
                let link = match &running.what {
                    What::Terminal(terminal) => terminal.link(),
                    What::Editor(editor) => editor.link(),
                };
                let base = running.links().base.clone()?;
                Some(Pressed {
                    target: link?.target,
                    base,
                })
            });
            let Some(pressed) = link else {
                return false;
            };
            self.click_pane(pane, tx);
            self.on_link = Some(pressed);
            return true;
        }
        let Some(Pressed { target, base }) = self.on_link.clone() else {
            return false;
        };
        if drag.phase == Phase::Up {
            self.on_link = None;
            if drag.dx.hypot(drag.dy) < CLICK && !drag.cancelled() {
                self.open_target(&base, &target, tx);
            }
        }
        true
    }

    /// Opens what commands asked for, on whatever machine they ran. Nobody clicked, so of a file of another machine only an
    /// image shows, and only while its tab does: an app never gets one, and the keys stay where they are.
    pub fn open_asked(&mut self, tx: &mut Tx) {
        for at in (0..self.machines.len()).map(At) {
            while let Ok((target, is)) = self.machines[at.0].link.links.try_recv() {
                let is_shown = self.at().is_some_and(|tab| tab.machine == at);
                match is {
                    // An address comes without `is`. With one it is a file, whatever its name looks like.
                    _ if at != HERE
                        && !(is.is_none() && is_address(&target))
                        && !(is == Some(LinkIs::Image) && is_shown) =>
                    {
                        self.complain(&is_on(&self.machines[at.0].name), tx.clock());
                    }
                    Some(is) if is != LinkIs::Text => self.open_linked_file(at, &target, is, tx),
                    _ => self.open_target(&self.base(at, None, Vec::new()), &target, tx),
                }
            }
        }
    }

    /// Opens an address, or asks the server that has the file what it is. A text opens there at once, and for the rest see
    /// [`Window::open_linked`]. `base`: of the text with the link.
    pub fn open_target(&mut self, base: &Base, target: &str, tx: &mut Tx) {
        if is_address(target) {
            if let Err(why) = tx.open_url(target) {
                self.complain(&why.to_string(), tx.clock());
            }
            return;
        }
        let machine = &self.machines[base.machine.0];
        let path = match &base.away {
            // Kea has no server there. A file with the same path can be here too, and it is another one.
            Some(name) => Err(is_on(name)),
            None => path_in(target, &machine.hosts),
        };
        let path = match path {
            Ok(path) => path,
            Err(why) => return self.complain(&why, tx.clock()),
        };
        let mut args = Map::from_iter([
            ("target".to_owned(), json!(path)),
            ("ask".to_owned(), json!(true)),
        ]);
        let beside = base.pane.or_else(|| self.pane_of(base.machine));
        args.extend(beside.map(|pane| ("from".to_owned(), json!(pane))));
        if !base.folders.is_empty() {
            let folders = base.folders.iter().map(|one| one.clone().into_os_string());
            let folders: Vec<_> = folders.map(Text::from).collect();
            args.insert("folders".to_owned(), json!(folders));
        }
        // What went wrong stands where the person is.
        let answer = self.call("link.open", base.machine, self.focus(), args);
        self.wait(To::Linked, base.machine, answer, tx);
    }

    /// A pane for a text that opens from a page: the one with the keys, or else the first one of that machine.
    fn pane_of(&self, machine: At) -> Option<PaneId> {
        let focus = self.focus().filter(|pane| pane.machine == machine);
        let first = || {
            let mut projects = self.projects(machine).iter();
            projects.find_map(|project| Some(project.panes().next()?.id))
        };
        focus.map(|pane| pane.id).or_else(first)
    }

    /// The answer to a click: what a file is that did not open there. `did`: of any command.
    pub fn open_linked(&mut self, machine: At, did: &Map<String, Value>, tx: &mut Tx) {
        let is = did.get("is").cloned().map(serde_json::from_value);
        let Some(Ok(is)) = is else {
            return;
        };
        match (is, did.get("file").and_then(Value::as_str)) {
            (LinkIs::Text, _) => {
                let why = "Open a project first: a text opens beside one of its panes.";
                self.complain(why, tx.clock());
            }
            (_, Some(file)) => self.open_linked_file(machine, file, is, tx),
            (_, None) => self.complain("The path of this file is no text.", tx.clock()),
        }
    }

    /// Opens a file that is no text here, also one of another computer. `file`: its whole path there.
    fn open_linked_file(&mut self, machine: At, file: &str, is: LinkIs, tx: &mut Tx) {
        let path = Path::new(file);
        let gets = match is {
            LinkIs::Image => Gets::Image,
            _ if machine == HERE => return self.open_with_app(path, tx),
            LinkIs::Other if is_document(path) => Gets::Document,
            _ => {
                let why = is_on(&self.machines[machine.0].name);
                return self.complain(&why, tx.clock());
            }
        };
        self.fetch(machine, path.to_owned(), gets, tx.clock());
    }

    /// A file of this computer.
    fn open_with_app(&mut self, path: &Path, tx: &mut Tx) {
        let failed = match opens(path) {
            Ok(Opens::Path(path)) => open_path(path, tx).err(),
            Ok(Opens::Around(path)) => tx.reveal_path(path).err().map(|why| why.to_string()),
            Err(why) => Some(why),
        };
        if let Some(why) = failed {
            self.complain(&why, tx.clock());
        }
    }

    /// Shows or opens a file that came. Gives whether there is something new to draw.
    pub fn open_fetched(&mut self, tx: &mut Tx) -> bool {
        let came = self.take_fetched();
        let is_new = !came.is_empty();
        for (machine, path, got) in came {
            match got {
                Ok(Got::Image(name)) => self.show_image(name, tx.clock()),
                // The bytes are from another computer, so they count, and not only the name.
                Ok(Got::Document(copy)) => match opens(&copy) {
                    Ok(Opens::Path(copy)) => {
                        if let Err(why) = open_path(copy, tx) {
                            self.complain(&why, tx.clock());
                        }
                    }
                    Ok(Opens::Around(_)) | Err(_) => {
                        let why = is_on(&self.machines[machine.0].name);
                        self.complain(&why, tx.clock());
                    }
                },
                // Such as one that is too large for Kea. The app of the system can have a way.
                Err(_) if machine == HERE => self.open_with_app(&path, tx),
                Err(why) => {
                    let name = path.file_name().unwrap_or_default().display();
                    self.complain(&plain(&format!("{name}: {why}")), tx.clock());
                }
            }
        }
        is_new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(folder: &Path) -> Base {
        Base {
            machine: HERE,
            pane: None,
            away: None,
            folders: vec![folder.to_owned()],
            home: Some(folder.to_owned()),
            words: Words::Paths,
            has_line: true,
        }
    }

    /// A folder of its own, which stays: the system clears it.
    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("kea-links-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::canonicalize(folder).unwrap()
    }

    fn found<'a>(text: &'a str, base: &Base) -> Vec<&'a str> {
        let mut all = find(text, base);
        all.sort_by_key(|found| found.at.start);
        all.into_iter().map(|found| &text[found.at]).collect()
    }

    #[test]
    fn an_address_ends_where_the_sentence_goes_on() {
        let base = base(Path::new("/nowhere"));
        for (text, is) in [
            ("see https://a.b/c.", vec!["https://a.b/c"]),
            ("(https://a.b/c), or", vec!["https://a.b/c"]),
            ("https://a.b/Rust_(game) x", vec!["https://a.b/Rust_(game)"]),
            (
                "[x](http://a.b:80/?q=1&r=%20#z)",
                vec!["http://a.b:80/?q=1&r=%20#z"],
            ),
            (
                "'https://a.b' <HTTPS://c.d>",
                vec!["https://a.b", "HTTPS://c.d"],
            ),
            ("mail mailto:me@a.b, please", vec!["mailto:me@a.b"]),
            ("https://a.b/é│", vec!["https://a.b/é"]),
            ("https://a.b/so-lo… x", vec![]),
            ("https:// mailto:x javascript:alert(1) ssh://a.b", vec![]),
        ] {
            assert_eq!(found(text, &base), is, "{text}");
        }
    }

    #[test]
    fn a_path_is_a_link_when_the_file_is_there() {
        let folder = folder("paths");
        let base = base(&folder);
        fs::create_dir_all(folder.join("src/(app)/[slug]")).unwrap();
        for name in [
            "src/main.rs",
            "src/(app)/[slug]/page.svelte",
            "a b.png",
            "Makefile",
        ] {
            fs::write(folder.join(name), "x").unwrap();
        }
        let whole = folder.join("a b.png").display().to_string();
        for (text, is) in [
            ("error in src/main.rs:20:5: no", vec!["src/main.rs:20:5"]),
            (
                "(src/main.rs:20), ./src/main.rs.",
                vec!["src/main.rs:20", "./src/main.rs"],
            ),
            ("--file=src/main.rs,Makefile", vec!["src/main.rs"]),
            (
                "src/(app)/[slug]/page.svelte:3",
                vec!["src/(app)/[slug]/page.svelte:3"],
            ),
            (
                "'a b.png' ~/src and/or src gone.rs",
                vec!["a b.png", "~/src"],
            ),
            (&format!("at {whole} now"), vec![&whole[..]]),
            (
                "https://a.b/src/main.rs src/main.rs",
                vec!["https://a.b/src/main.rs", "src/main.rs"],
            ),
            ("a // b .. ../", vec![]),
        ] {
            assert_eq!(found(text, &base), is, "{text}");
        }
        let all = Base {
            words: Words::All,
            ..base.clone()
        };
        assert_eq!(found("Makefile src gone", &all), ["Makefile", "src"]);
        // Nobody looks on another computer.
        let far = Base {
            machine: At(1),
            ..base
        };
        let text = "~/x /etc and/or b/c.rs:2 main.rs";
        assert_eq!(found(text, &far), ["~/x", "/etc", "b/c.rs:2"]);
        let shell = Base {
            words: Words::All,
            ..far
        };
        let text = "main.rs run.sh:2 (a.png), Makefile 1.5 and/or";
        assert_eq!(found(text, &shell), ["main.rs", "run.sh:2", "a.png"]);
    }

    #[test]
    fn in_the_text_of_an_editor_a_path_is_for_neovim_on_linux() {
        let folder = folder("editor");
        fs::write(folder.join("Button.svelte"), "x").unwrap();
        let is_link = |text: &str| {
            let letters = text.chars().zip(0..).map(|(c, col)| Letter {
                row: 0,
                col,
                text: c.to_string(),
            });
            let letters: Vec<_> = letters.collect();
            let nth = text.len() - 2;
            Shown::find(&letters, nth, &base(&folder)).map(|link| link.is_in_editors())
        };
        let import = "import Button from './Button.svelte'";
        assert_eq!(is_link(import), Some(cfg!(target_os = "macos")));
        for address in ["see https://a.test/b", "to mailto:me@a.test"] {
            assert_eq!(is_link(address), Some(true), "{address}");
        }
    }

    #[test]
    fn a_click_runs_no_program() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let folder = folder("programs");
        let file = |name: &str, says: &str, mode: u32| {
            let path = folder.join(name);
            fs::write(&path, says).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            path
        };
        let does = |path: &Path| opens(path).unwrap();
        for path in [
            file("a.txt", "x", 0o644),
            file("a.pdf", "%PDF", 0o644),
            file("a.rs", "x", 0o644),
        ] {
            assert_eq!(does(&path), Opens::Path(path));
        }
        assert_eq!(does(&folder), Opens::Path(folder.clone()));
        let app = folder.join("Some.app");
        fs::create_dir_all(&app).unwrap();
        let script = file("run", "#!/bin/sh\n", 0o644);
        for path in [
            file("b.txt", "x", 0o755),
            file("b.desktop", "x", 0o644),
            file("entry", "\n# x\n[Desktop Entry]\nExec=x", 0o644),
            file("b.COMMAND", "x", 0o644),
            file("binary", "\x7fELF", 0o644),
            file("alias", "book\0\0\0\0mark\0\0\0\0", 0o644),
            file("x.pl", "x", 0o644),
            file("x.terminal", "x", 0o644),
            app,
            script.clone(),
        ] {
            assert_eq!(does(&path), Opens::Around(path));
        }
        // A name says nothing about what it leads to.
        let link = folder.join("photo.png");
        let _ = symlink(&script, &link);
        assert_eq!(does(&link), Opens::Around(script));
    }

    #[test]
    fn a_long_address_still_says_where_it_goes() {
        let long = "a".repeat(300);
        assert_eq!(seen("https://a.b/c"), "https://a.b/c");
        assert!(seen(&format!("https://a.b/{long}")).starts_with("https://a.b/aaa"));
        for before in [format!("bank.test:{long}@"), format!("bank.test.{long}.")] {
            let says = seen(&format!("https://{before}real.test/bank.test/{long}"));
            assert!(says.ends_with("real.test…"), "{says}");
        }
        let mail = format!("mailto:me@real.test?body={long}://bank.test");
        assert!(seen(&mail).starts_with("mailto:me@real.test?"));
    }

    #[test]
    fn a_link_is_a_path_of_the_computer_that_it_names() {
        let hosts = ["pc".to_owned()];
        let does = |target: &str| path_in(target, &hosts);
        for (target, path) in [
            ("/a.rs:20:5", "/a.rs:20:5"),
            ("src/a.rs", "src/a.rs"),
            ("file:///a%20b", "/a b"),
            ("FILE://pc.lan/a", "/a"),
        ] {
            assert_eq!(does(target).as_deref(), Ok(path));
        }
        let why = does("file://mac/a.txt").unwrap_err();
        assert_eq!(why, "This file is on mac, and not on this computer.");
        for bad in ["vscode://x", "file://pc", "/a\u{1b}[2J"] {
            assert!(does(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_copy_is_only_for_this_person_and_no_program_opens() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let copy = keep_copy("plan.pdf", b"%PDF-1.7").unwrap();
        assert_eq!(fs::read(&copy).unwrap(), b"%PDF-1.7");
        assert_eq!((mode(&copy), mode(copy.parent().unwrap())), (0o400, 0o700));
        assert!(matches!(opens(&copy), Ok(Opens::Path(_))));
        let other = keep_copy("plan.pdf", b"\x7fELF").unwrap();
        assert!(matches!(opens(&other), Ok(Opens::Around(_))));
        for (name, is) in [
            ("a.PDF", true),
            ("a.sh", false),
            ("a.docm", false),
            ("pdf", false),
        ] {
            assert_eq!(is_document(Path::new(name)), is, "{name}");
        }
    }

    #[test]
    fn the_line_stays_with_a_path() {
        let folder = folder("line");
        fs::write(folder.join("a.rs"), "x").unwrap();
        let base = base(&folder);
        let whole = folder.join("a.rs").display().to_string();
        let first = |text: &str| find(text, &base).remove(0).target;
        assert_eq!(first("at (a.rs:20:5)."), format!("{whole}:20:5"));
        assert_eq!(
            first("at ./a.rs"),
            folder.join("./a.rs").display().to_string()
        );
        assert_eq!(base.named("a.rs:7"), Some(format!("{whole}:7")));
        assert_eq!(base.named("a.rs#top"), Some(whole));
    }
}
