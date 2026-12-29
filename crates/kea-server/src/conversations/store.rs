//! The saved conversations on this disk: `conversations/<project>/<agent>-<ID>/` in the folder of the profile. The
//! protocol describes the files, because they stay for years and other computers get the same ones.
//!
//! - `parts/000001.gz` and so on: each is written once, and never changed.
//! - `conversation.json` says which parts make which file. It is swapped last, so a save counts as a whole or not at all.
//!   A part that it does not name is of a save that did not finish, or of an older form: nobody reads it.
//!
//! The files of an agent are only read. They hold secrets, so no error has a text of them.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use kea_protocol::state::ProjectId;
use kea_protocol::text::Text;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::claude::{self, Index, Unreadable};
use crate::file;
use crate::resume::{KEEPS, Keeps};

/// In the folder of the profile.
const FOLDER: &str = "conversations";
const LIST: &str = "conversation.json";
const PARTS: &str = "parts";
/// Raise it when an older Kea would do something wrong with the files, also when it would drop a new field.
const VERSION: u32 = 1;
/// Of a part, before it is packed. A connection to the account takes 32 MiB in one message, and to read from the middle,
/// all of a part before it is unpacked.
const MOST_PART: u64 = 16 << 20;
/// The folders of an agent are not deeper than 3.
const DEEPEST: usize = 8;

/// Among the files of a conversation.
const FORM: &str = "form.jsonl";
/// The files of the agent, each with its place below the folder where the agent keeps them.
const OF_AGENT: &str = "agent/";
const PICTURES: &str = "pictures/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Which {
    pub project: ProjectId,
    pub agent: &'static str,
    pub id: String,
}

/// What `conversation.json` has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// The version.
    saved: u32,
    pub project: Of,
    pub agent: String,
    pub id: String,
    /// The one of `files` with the conversation itself. Others can have the same ID in another folder of the agent.
    file: String,
    /// Where it began.
    pub folder: Option<Text>,
    pub title: Option<String>,
    /// When something new was saved last, in seconds since 1970.
    pub at: u64,
    /// The number of the next part.
    next: u64,
    files: BTreeMap<String, Kept>,
    form: Form,
    /// What a file of the agent was, when its beginning is not the same any more. Nothing else has it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    before: Vec<Before>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Of {
    pub id: ProjectId,
    /// At the last save, for a person who finds these files.
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// When the agent wrote it last: seconds since 1970, and nanoseconds. With the same time and length, it is the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified: Option<(u64, u32)>,
    parts: Vec<Part>,
}

/// The parts of a file one after the other, unpacked, are the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Part {
    /// Its number, and the name of its file.
    part: u64,
    /// Where it ends in the file.
    until: u64,
    /// Of the packed part.
    size: u64,
    /// Of the file from its beginning until there.
    sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Form {
    /// The last lines, which come after the parts of the form. They change with almost every turn.
    end: String,
    /// Why the form does not have all: this Kea cannot read the file of the agent. The file itself is saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    missing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Before {
    file: String,
    /// When the other one came, in seconds since 1970.
    until: u64,
    parts: Vec<Part>,
}

impl Kept {
    fn len(&self) -> u64 {
        self.parts.last().map_or(0, |part| part.until)
    }
}

impl Saved {
    /// The bytes that the agent wrote, and those that they take here with all else.
    pub fn sizes(&self) -> (u64, u64) {
        let own = self
            .files
            .iter()
            .filter(|(name, _)| name.starts_with(OF_AGENT));
        let before = self.before.iter().flat_map(|before| &before.parts);
        let parts = self.files.values().flat_map(|kept| &kept.parts);
        (
            own.map(|(_, kept)| kept.len()).sum(),
            parts.chain(before).map(|part| part.size).sum(),
        )
    }

    /// Where the agent has the file. `None`: this Kea does not know the agent.
    pub fn own_file(&self, home: &Path) -> Option<PathBuf> {
        place_of(home, keeps(&self.agent)?, &self.file)
    }

    /// Whether the file of the agent is another one than at the last save.
    pub fn is_old(&self, home: &Path) -> bool {
        let about = self.own_file(home).and_then(|file| file.metadata().ok());
        let kept = self.files.get(&self.file);
        about.is_some_and(|about| {
            !kept.is_some_and(|kept| kept.modified == modified(&about) && kept.len() == about.len())
        })
    }

    pub fn which(&self) -> Option<Which> {
        Some(Which {
            project: self.project.id,
            agent: keeps(&self.agent)?.agent,
            id: self.id.clone(),
        })
    }
}

/// Why something is not saved, or cannot be read. No text of a conversation is in it.
#[derive(Debug)]
pub enum Trouble {
    Disk(io::Error),
    /// A newer Kea saved it.
    Newer,
    /// These files are not as Kea wrote them.
    Damaged(&'static str),
}

impl From<io::Error> for Trouble {
    fn from(why: io::Error) -> Trouble {
        Trouble::Disk(why)
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, to: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Trouble::Disk(why) if why.kind() == ErrorKind::StorageFull => {
                to.write_str("the disk is full")
            }
            Trouble::Disk(why) => write!(to, "the disk says: {why}"),
            Trouble::Newer => to.write_str("a newer Kea saved this conversation. Update Kea"),
            Trouble::Damaged(what) => write!(to, "the saved conversation is damaged: {what}"),
        }
    }
}

/// Where the next part of the form begins, for a reader that takes it part by part.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    /// The part that has the byte before it. While the list has this part, nothing before it has changed.
    pub part: u64,
    pub at: u64,
}

#[derive(Clone)]
pub struct Store {
    folder: PathBuf,
}

impl Store {
    pub fn new(profile: &Path) -> Store {
        let folder = profile.join(FOLDER);
        Store { folder }
    }

    /// The highest number of a project that has something here. When the state is lost, a new project must not get the
    /// conversations of an old one.
    pub fn highest_project(&self) -> u64 {
        self.projects().into_iter().max().unwrap_or(0)
    }

    fn projects(&self) -> Vec<u64> {
        let folders = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        folders
            .filter_map(|folder| folder.file_name().to_str()?.parse().ok())
            .collect()
    }

    fn folder_of(&self, project: ProjectId, agent: &str, id: &str) -> PathBuf {
        let project = self.folder.join(project.0.to_string());
        project.join(format!("{agent}-{id}"))
    }

    /// Of one project, or of all of them. What cannot be read is left out.
    pub fn all(&self, project: Option<ProjectId>) -> Vec<Saved> {
        let projects = project.map_or_else(|| self.projects(), |project| vec![project.0]);
        let folders = projects.into_iter().flat_map(|project| {
            let folder = self.folder.join(project.to_string());
            fs::read_dir(folder).into_iter().flatten().flatten()
        });
        folders
            .filter_map(|folder| read(&folder.path()).ok()?)
            .collect()
    }

    /// The conversation with this ID that was saved last, in one project or in any.
    pub fn find(&self, project: Option<ProjectId>, id: &str) -> Result<Option<Saved>, Trouble> {
        let projects = project.map_or_else(|| self.projects(), |project| vec![project.0]);
        let mut newest: Option<Saved> = None;
        for project in projects {
            for keeps in &KEEPS {
                let found = read(&self.folder_of(ProjectId(project), keeps.agent, id))?;
                if let Some(found) = found
                    && newest.as_ref().is_none_or(|newest| newest.at < found.at)
                {
                    newest = Some(found);
                }
            }
        }
        Ok(newest)
    }

    /// Saves what is new since the last time. `file`: the one of the agent, in the folder where it keeps them. Whether
    /// there was something new.
    pub fn save(
        &self,
        which: &Which,
        name: Option<&str>,
        home: &Path,
        file: &Path,
    ) -> Result<bool, Trouble> {
        let keeps = keeps(which.agent).ok_or(Trouble::Damaged("an unknown agent"))?;
        let own = file.strip_prefix(home.join(keeps.folder)).ok();
        let own = own.and_then(|own| Some(format!("{OF_AGENT}{}", own.to_str()?)));
        let own = own.ok_or_else(|| io::Error::other("the file is in no folder of the agent"))?;
        // Before anything is written: without it, there is nothing to save.
        let main = claude::open(file, 0)?;
        let folder = self.folder_of(which.project, which.agent, &which.id);
        let before = match read(&folder) {
            Ok(Some(saved)) => saved,
            Ok(None) => begin(&folder, which, &own, 1)?,
            Err(Trouble::Damaged(_)) => {
                let aside = format!("{LIST}.broken-{}", seconds());
                fs::rename(folder.join(LIST), folder.join(aside))?;
                begin(&folder, which, &own, highest_part(&folder) + 1)?
            }
            Err(why) => return Err(why),
        };
        let mut now = before.clone();
        now.file = own;
        if let Some(name) = name {
            now.project.name = name.to_owned();
        }
        let mut writes = Writes {
            folder: folder.join(PARTS),
            next: now.next,
        };
        if let Err(why) = collect(&mut now, &mut writes, (keeps, file, main)) {
            writes.take_back(before.next);
            return Err(why);
        }
        now.next = writes.next;
        if now == before {
            return Ok(false);
        }
        now.at = seconds();
        file::sync(&File::open(&writes.folder)?)?;
        wrote();
        write(&folder, &now)?;
        Ok(true)
    }

    /// A part of the common form as it was saved, of `most` bytes at most, and where the next one begins.
    pub fn form(
        &self,
        saved: &Saved,
        from: Option<&Mark>,
        most: usize,
    ) -> Result<(String, Option<Mark>), Trouble> {
        let none = Kept::default();
        let parts = &saved.files.get(FORM).unwrap_or(&none).parts;
        let at = match from {
            None => 0,
            Some(from) => {
                let part = parts.iter().find(|part| part.part == from.part);
                let is_there = part.is_some_and(|part| from.at <= part.until);
                (is_there.then_some(from.at)).ok_or(Trouble::Damaged("this part of it changed"))?
            }
        };
        let folder = self.folder_of(saved.project.id, &saved.agent, &saved.id);
        let mut bytes = Vec::new();
        Content::of(&folder, parts, at)
            .take(most as u64)
            .read_to_end(&mut bytes)?;
        // It can end in the middle of a character.
        let whole = match std::str::from_utf8(&bytes) {
            Ok(text) => text.len(),
            Err(why) if why.error_len().is_none() => why.valid_up_to(),
            Err(_) => return Err(Trouble::Damaged("it is no text")),
        };
        bytes.truncate(whole);
        let mut text = String::from_utf8(bytes).expect("it was looked at");
        let at = at + text.len() as u64;
        let next = parts.iter().find(|part| at <= part.until);
        let is_all = parts.last().is_none_or(|last| last.until == at);
        // Alone, it always fits.
        if is_all && (text.is_empty() || text.len() + saved.form.end.len() <= most) {
            text += &saved.form.end;
            return Ok((text, None));
        }
        let part = next.map(|part| part.part);
        Ok((text, part.map(|part| Mark { part, at })))
    }

    /// Why the form does not have all of it.
    pub fn form_lacks(saved: &Saved) -> Option<&str> {
        saved.form.missing.as_deref()
    }

    /// Puts the files of the agent back where it had them. One that is there stays as it is. The conversation itself is
    /// last, so when it is there, all else is.
    pub fn put_back(&self, saved: &Saved, home: &Path) -> Result<(), Trouble> {
        let keeps = keeps(&saved.agent).ok_or(Trouble::Damaged("an unknown agent"))?;
        let folder = self.folder_of(saved.project.id, &saved.agent, &saved.id);
        // The helpers and the long outputs of this file, and not those of another one with the same ID.
        let beside = saved.file.rsplit_once('.').map_or("", |(name, _)| name);
        let is_beside =
            |name: &str| (name.strip_prefix(beside)).is_some_and(|rest| rest.starts_with('/'));
        let sides = saved.files.iter().filter(|(name, _)| is_beside(name));
        let own = saved.files.get_key_value(&saved.file);
        let own = own.ok_or(Trouble::Damaged("it has no file of the agent"))?;
        for (name, kept) in sides.chain([own]) {
            let to = place_of(home, keeps, name).ok_or(Trouble::Damaged("a strange name"))?;
            if fs::symlink_metadata(&to).is_ok() {
                continue;
            }
            put(&to, Content::of(&folder, &kept.parts, 0), kept)?;
        }
        Ok(())
    }
}

/// Writes a new file as a whole, or none, and never over another one.
fn put(to: &Path, mut content: impl Read, kept: &Kept) -> Result<(), Trouble> {
    let folder = to.parent().ok_or(Trouble::Damaged("a strange name"))?;
    make(folder)?;
    let new = folder.join(format!(".kea-{}", file::random()?));
    let written = (|| {
        let mut file = private(&new)?;
        let (mut hash, mut bytes) = (Sha256::new(), vec![0; 1 << 20]);
        loop {
            let read = content.read(&mut bytes)?;
            if read == 0 {
                break;
            }
            hash.update(&bytes[..read]);
            file.write_all(&bytes[..read])?;
        }
        let is_it = kept
            .parts
            .last()
            .is_none_or(|last| last.sha256 == hex(&hash));
        if !is_it {
            return Err(Trouble::Damaged("a part is another one"));
        }
        file::sync(&file)?;
        // Not `rename`, which takes the place of what is there.
        match fs::hard_link(&new, to) {
            Err(why) if why.kind() != ErrorKind::AlreadyExists => Err(why.into()),
            _ => Ok(()),
        }
    })();
    let _ = fs::remove_file(&new);
    written?;
    Ok(file::sync(&File::open(folder)?)?)
}

fn keeps(agent: &str) -> Option<&'static Keeps> {
    KEEPS.iter().find(|keeps| keeps.agent == agent)
}

/// Where a file of the agent is. The name comes from a file on the disk, so it must not lead out of the folder.
fn place_of(home: &Path, keeps: &Keeps, name: &str) -> Option<PathBuf> {
    let own = Path::new(name.strip_prefix(OF_AGENT)?);
    let is_plain = own
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    is_plain.then(|| home.join(keeps.folder).join(own))
}

fn modified(about: &fs::Metadata) -> Option<(u64, u32)> {
    let since = about.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((since.as_secs(), since.subsec_nanos()))
}

fn seconds() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

fn hex(hash: &Sha256) -> String {
    let hash = hash.clone().finalize();
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `None`: nothing is saved there.
fn read(folder: &Path) -> Result<Option<Saved>, Trouble> {
    #[derive(Deserialize)]
    struct Version {
        saved: u32,
    }
    let bytes = match fs::read(folder.join(LIST)) {
        Err(why) if matches!(why.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        bytes => bytes?,
    };
    let damaged = |_| Trouble::Damaged("its list cannot be read");
    let Version { saved } = serde_json::from_slice(&bytes).map_err(damaged)?;
    if saved > VERSION {
        return Err(Trouble::Newer);
    }
    serde_json::from_slice(&bytes).map(Some).map_err(damaged)
}

fn write(folder: &Path, saved: &Saved) -> io::Result<()> {
    let bytes = serde_json::to_vec(saved).expect("it has only string keys");
    file::swap(folder, LIST, &bytes)?;
    wrote();
    Ok(())
}

/// The list without a file. From now on, a server that starts knows of this conversation and looks at it, also when the
/// first save does not end.
fn begin(folder: &Path, which: &Which, own: &str, next: u64) -> Result<Saved, Trouble> {
    make(&folder.join(PARTS))?;
    let saved = Saved {
        saved: VERSION,
        project: Of {
            id: which.project,
            name: String::new(),
        },
        agent: which.agent.to_owned(),
        id: which.id.clone(),
        file: own.to_owned(),
        folder: None,
        title: None,
        at: seconds(),
        next,
        files: BTreeMap::new(),
        form: Form::default(),
        before: Vec::new(),
    };
    write(folder, &saved)?;
    Ok(saved)
}

/// Makes a folder and those around it, only for this user. After a power cut they are still there.
fn make(folder: &Path) -> io::Result<()> {
    if folder.is_dir() {
        return Ok(());
    }
    if let Some(around) = folder.parent() {
        make(around)?;
        match DirBuilder::new().mode(0o700).create(folder) {
            Err(why) if why.kind() != ErrorKind::AlreadyExists => return Err(why),
            _ => file::sync(&File::open(around)?)?,
        }
        wrote();
    }
    Ok(())
}

fn private(path: &Path) -> io::Result<File> {
    (OpenOptions::new().write(true).create(true).truncate(true))
        .mode(0o600)
        .open(path)
}

fn name_of(part: u64) -> String {
    format!("{part:06}.gz")
}

fn highest_part(folder: &Path) -> u64 {
    let parts = fs::read_dir(folder.join(PARTS)).into_iter().flatten();
    let number = |name: &OsStr| name.to_str()?.strip_suffix(".gz")?.parse().ok();
    let numbers = parts.flatten().filter_map(|part| number(&part.file_name()));
    numbers.max().unwrap_or(0)
}

/// Writes new parts. The list does not name them yet, so a part with this number can be there from a save that did not
/// finish.
struct Writes {
    folder: PathBuf,
    next: u64,
}

impl Writes {
    fn part(&mut self, bytes: &[u8]) -> io::Result<(u64, u64)> {
        let mut packed = GzEncoder::new(Vec::new(), Compression::default());
        packed.write_all(bytes)?;
        let packed = packed.finish()?;
        let part = self.next;
        self.next += 1;
        let mut file = private(&self.folder.join(name_of(part)))?;
        wrote();
        file.write_all(&packed)?;
        file::sync(&file)?;
        wrote();
        Ok((part, packed.len() as u64))
    }

    /// The disk is full, or something else is wrong: what no list names gives its room back.
    fn take_back(&self, from: u64) {
        for part in from..self.next {
            let _ = fs::remove_file(self.folder.join(name_of(part)));
        }
    }

    /// Compares a file with its parts from before, and writes what is new. Gives how many of those still are its
    /// beginning, and the new ones. `open`: the file from this byte on.
    fn follow<R: Read>(
        &mut self,
        parts: &[Part],
        open: impl Fn(u64) -> io::Result<R>,
    ) -> io::Result<(usize, Vec<Part>)> {
        let mut bytes = Vec::new();
        let (mut hash, mut at, mut same) = (Sha256::new(), 0, 0);
        let mut reader = open(0)?;
        for part in parts {
            let mut now = hash.clone();
            let read = io::copy(
                &mut (&mut reader).take(part.until - at),
                &mut Hashing(&mut now),
            )?;
            if at + read < part.until || hex(&now) != part.sha256 {
                reader = open(at)?;
                break;
            }
            (hash, at) = (now, part.until);
            same += 1;
        }
        let mut new = Vec::new();
        loop {
            bytes.clear();
            (&mut reader).take(MOST_PART).read_to_end(&mut bytes)?;
            if bytes.is_empty() {
                return Ok((same, new));
            }
            hash.update(&bytes);
            at += bytes.len() as u64;
            let (part, size) = self.part(&bytes)?;
            new.push(Part {
                part,
                until: at,
                size,
                sha256: hex(&hash),
            });
        }
    }
}

struct Hashing<'a>(&'a mut Sha256);

impl Write for Hashing<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn collect(
    now: &mut Saved,
    writes: &mut Writes,
    (keeps, path, main): (&Keeps, &Path, File),
) -> Result<(), Trouble> {
    let before = now.files.clone();
    let own = now.file.clone();
    let mut sides = Vec::new();
    let beside = own.rsplit_once('.').map_or(&*own, |(name, _)| name);
    side_files(&path.with_extension(""), beside, 0, &mut sides);
    for (name, path) in sides {
        // It can be gone by now.
        let Ok(file) = claude::open(&path, libc::O_NOFOLLOW) else {
            continue;
        };
        let has_lines = path
            .extension()
            .is_some_and(|ending| ending == keeps.ending);
        keep(now, writes, (name, &file, has_lines))?;
    }
    let len = keep(now, writes, (own, &main, true))?;
    if now.files == before && now.form.missing.is_none() {
        return Ok(());
    }
    let index = match Index::of(path, Some(len)) {
        Ok(index) => index,
        Err(why) => return lacks(now, why),
    };
    keep_form(now, writes, &index)
}

/// The file of the agent is saved, and the form stays as it was.
fn lacks(now: &mut Saved, why: Unreadable) -> Result<(), Trouble> {
    now.form.missing = Some(match why {
        Unreadable::System(why) => return Err(why.into()),
        Unreadable::NotKnown(why) => why,
        Unreadable::Changed => "it changed while Kea read it".to_owned(),
    });
    Ok(())
}

/// All files in this folder, also in those that are in it. A link can lead to anything, so none counts.
fn side_files(folder: &Path, name: &str, depth: usize, to: &mut Vec<(String, PathBuf)>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (Ok(kind), Some(own)) = (
            entry.file_type(),
            entry.file_name().to_str().map(str::to_owned),
        ) else {
            continue;
        };
        let name = format!("{name}/{own}");
        if kind.is_file() {
            to.push((name, entry.path()));
        } else if kind.is_dir() && depth < DEEPEST {
            side_files(&entry.path(), &name, depth + 1, to);
        }
    }
}

/// Of a file with lines, only the whole ones: whoever goes on with it writes behind the last one. Gives the length that
/// counts.
fn keep(
    now: &mut Saved,
    writes: &mut Writes,
    (name, file, has_lines): (String, &File, bool),
) -> Result<u64, Trouble> {
    let about = file.metadata()?;
    let modified = modified(&about);
    let len = match has_lines {
        true => whole_lines(file, about.len())?,
        false => about.len(),
    };
    let old = now.files.get(&name).cloned().unwrap_or_default();
    if now.files.contains_key(&name) && old.modified == modified && old.len() == len {
        return Ok(len);
    }
    let open = |from: u64| {
        let mut file = file;
        file.seek(SeekFrom::Start(from))?;
        Ok(file.take(len.saturating_sub(from)))
    };
    let (same, new) = writes.follow(&old.parts, open)?;
    let parts = [&old.parts[..same], &new].concat();
    if same < old.parts.len() {
        now.before.push(Before {
            file: name.clone(),
            until: seconds(),
            parts: old.parts,
        });
    }
    now.files.insert(name, Kept { modified, parts });
    Ok(len)
}

fn whole_lines(file: &File, len: u64) -> io::Result<u64> {
    let mut bytes = vec![0; 64 << 10];
    let mut end = len;
    while end > 0 {
        let begin = end.saturating_sub(bytes.len() as u64);
        let bytes = &mut bytes[..(end - begin) as usize];
        file.read_exact_at(bytes, begin)?;
        if let Some(at) = bytes.iter().rposition(|byte| *byte == b'\n') {
            return Ok(begin + at as u64 + 1);
        }
        end = begin;
    }
    Ok(0)
}

fn keep_form(now: &mut Saved, writes: &mut Writes, index: &Index) -> Result<(), Trouble> {
    let with_pictures = RefCell::new(Vec::new());
    let open = |from| {
        with_pictures.borrow_mut().clear();
        let mut reader = FormReader {
            index,
            step: 0,
            text: Vec::new(),
            read: 0,
            at: 0,
            with_pictures: &with_pictures,
        };
        io::copy(&mut (&mut reader).take(from), &mut io::sink())?;
        Ok(reader)
    };
    let old = now.files.get(FORM).cloned().unwrap_or_default().parts;
    let (same, new) = match writes.follow(&old, open) {
        Ok(done) => done,
        // Of the reader of the agent's file, and of nothing else.
        Err(why) if why.kind() == ErrorKind::InvalidData => {
            now.form.missing = Some(why.to_string());
            return Ok(());
        }
        Err(why) => return Err(why.into()),
    };
    let mut end = String::new();
    for step in index.body().. {
        match index.step(step) {
            Ok(Some(lines)) => end += &lines,
            Ok(None) => break,
            Err(why) => return lacks(now, why),
        }
    }
    let known = same.checked_sub(1).map_or(0, |last| old[last].until);
    // The pictures of what is before it are there already.
    let steps = with_pictures.into_inner().into_iter();
    for (step, _) in steps.filter(|(_, until)| *until > known) {
        let pictures = match index.pictures(step) {
            Ok(pictures) => pictures,
            Err(why) => return lacks(now, why),
        };
        for (name, bytes) in pictures {
            let name = format!("{PICTURES}{name}");
            if now.files.contains_key(&name) {
                continue;
            }
            let (_, parts) = writes.follow(&[], |_| Ok(&bytes[..]))?;
            let modified = None;
            now.files.insert(name, Kept { modified, parts });
        }
    }
    let parts = [&old[..same], &new].concat();
    let modified = None;
    now.files.insert(FORM.to_owned(), Kept { modified, parts });
    now.form = Form { end, missing: None };
    now.title = index.title().map(str::to_owned);
    now.folder = index.head().folder.clone();
    Ok(())
}

/// The form as one text, without its end.
struct FormReader<'a> {
    index: &'a Index,
    step: usize,
    text: Vec<u8>,
    read: usize,
    at: u64,
    /// Each step that can have some, and where its text ends.
    with_pictures: &'a RefCell<Vec<(usize, u64)>>,
}

impl Read for FormReader<'_> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        while self.read == self.text.len() {
            if self.step == self.index.body() {
                return Ok(0);
            }
            let odd = |why: &str| io::Error::new(ErrorKind::InvalidData, why);
            let lines = self.index.step(self.step).map_err(|why| match why {
                Unreadable::System(why) => why,
                Unreadable::NotKnown(why) => odd(&why),
                Unreadable::Changed => odd("it changed while Kea read it"),
            })?;
            self.text = lines.unwrap_or_default().into_bytes();
            self.read = 0;
            self.at += self.text.len() as u64;
            let sign = b"\"pictures\":[";
            if self.text.windows(sign.len()).any(|text| text == sign) {
                self.with_pictures.borrow_mut().push((self.step, self.at));
            }
            self.step += 1;
        }
        let mut rest = &self.text[self.read..];
        let read = rest.read(to)?;
        self.read += read;
        Ok(read)
    }
}

/// The parts of a file one after the other, unpacked.
struct Content {
    /// Each with how much of its beginning is left out.
    parts: std::vec::IntoIter<(PathBuf, u64)>,
    now: Option<GzDecoder<File>>,
}

impl Content {
    fn of(folder: &Path, parts: &[Part], from: u64) -> Content {
        let begins = [0].into_iter().chain(parts.iter().map(|part| part.until));
        let parts = parts
            .iter()
            .zip(begins)
            .filter(|(part, _)| part.until > from);
        let file = |part: &Part| folder.join(PARTS).join(name_of(part.part));
        let parts = parts.map(|(part, begin)| (file(part), from.saturating_sub(begin)));
        Content {
            parts: parts.collect::<Vec<_>>().into_iter(),
            now: None,
        }
    }
}

impl Read for Content {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        loop {
            if let Some(part) = &mut self.now {
                let read = part.read(to)?;
                if read > 0 || to.is_empty() {
                    return Ok(read);
                }
            }
            let Some((path, without)) = self.parts.next() else {
                return Ok(0);
            };
            let mut part = GzDecoder::new(File::open(path)?);
            io::copy(&mut (&mut part).take(without), &mut io::sink())?;
            self.now = Some(part);
        }
    }
}

/// A test sees the disk as it is after each write.
#[cfg(not(test))]
fn wrote() {}

#[cfg(test)]
use tests::wrote;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    thread_local! {
        static AFTER: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
    }

    pub fn wrote() {
        // Not again for what the test itself writes.
        let after = AFTER.take();
        if let Some(mut after) = after {
            after();
            AFTER.set(Some(after));
        }
    }

    struct Place {
        root: PathBuf,
    }

    impl Place {
        fn new(name: &str) -> Place {
            let root = std::env::temp_dir().join(format!("kea-save-{}-{name}", std::process::id()));
            let place = Place { root };
            fs::create_dir_all(place.file().with_extension("").join("tool-results")).unwrap();
            place
        }

        fn file(&self) -> PathBuf {
            self.root.join("home/.claude/projects/-srv-shop/own.jsonl")
        }

        fn store(&self) -> Store {
            Store::new(&self.root.join("state"))
        }

        fn save(&self) -> bool {
            let home = self.root.join("home");
            (self.store())
                .save(&which(), Some("shop"), &home, &self.file())
                .unwrap()
        }

        fn write(&self, text: &str) {
            fs::write(self.file(), text).unwrap();
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn which() -> Which {
        Which {
            project: ProjectId(7),
            agent: "claude",
            id: "own".to_owned(),
        }
    }

    fn said(id: &str, before: &str, text: &str) -> String {
        let line = json!({
            "type": "user", "uuid": id, "parentUuid": before, "sessionId": "own", "cwd": "/srv/shop",
            "message": { "content": text }
        });
        format!("{line}\n")
    }

    /// The whole form, taken in parts of this size.
    fn form(store: &Store, saved: &Saved, most: usize) -> String {
        let (mut text, mut from) = (String::new(), None);
        loop {
            let (more, next) = store.form(saved, from.as_ref(), most).unwrap();
            text += &more;
            match next {
                Some(next) => from = Some(next),
                None => return text,
            }
        }
    }

    /// The file of the agent as it was saved.
    fn saved_file(store: &Store) -> String {
        let Some(saved) = store.find(None, "own").unwrap() else {
            return String::new();
        };
        let folder = store.folder_of(ProjectId(7), "claude", "own");
        let kept = saved.files.get(&saved.file).cloned().unwrap_or_default();
        let mut text = String::new();
        let mut content = Content::of(&folder, &kept.parts, 0);
        content.read_to_string(&mut text).unwrap();
        text
    }

    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).into_iter().flatten().flatten() {
            let to = to.join(entry.file_name());
            match entry.file_type().unwrap().is_dir() {
                true => copy(&entry.path(), &to),
                false => drop(fs::copy(entry.path(), to).unwrap()),
            }
        }
    }

    #[test]
    fn only_what_is_new_is_written_and_nothing_twice() {
        let place = Place::new("new");
        let first = said("p1", "", "The first word") + &said("p2", "p1", "aé漢");
        // The agent writes the next line now.
        place.write(&(first.clone() + "{\"type\":\"us"));
        let side = place.file().with_extension("").join("tool-results/b1.txt");
        fs::write(&side, "long").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", side.with_file_name("b2.txt")).unwrap();
        assert!(place.save());
        assert!(!place.save());
        let store = place.store();
        let before = store.find(None, "own").unwrap().unwrap();
        let all = first + &said("p3", "p2", "The last word");
        place.write(&all);
        assert!(place.save());
        let saved = store.find(None, "own").unwrap().unwrap();
        assert_eq!(saved_file(&store), all);
        assert_eq!(saved.files.len(), 3, "{:?}", saved.files.keys());
        // One part for the file, and one for the form.
        assert_eq!(saved.next, before.next + 2);
        for (name, kept) in &before.files {
            assert_eq!(saved.files[name].parts[..kept.parts.len()], kept.parts);
        }
        let index = Index::of(&place.file(), None).unwrap();
        let steps = (0..).map_while(|step| index.step(step).unwrap());
        let whole: String = steps.collect();
        for most in [whole.len(), 100, 7] {
            assert_eq!(form(&store, &saved, most), whole);
        }
    }

    /// Whenever the server is killed, the next one finds all of the last save, and goes on from there.
    #[test]
    fn a_kill_after_any_write_damages_nothing() {
        let place = Place::new("kill");
        let picture = json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } });
        let shows = json!({
            "type": "user", "uuid": "p2", "parentUuid": "p1", "message": { "content": [picture] }
        });
        let one = said("p1", "", "One");
        let two = format!("{one}{shows}\n");
        let three = two.clone() + &said("p3", "p2", "Three");
        // The last one has another beginning, so that something comes to `before`.
        let other = said("q1", "", "Other");
        let turns = [String::new(), one, two, three, other];
        let mut kills = 0;
        for at in 1..turns.len() {
            let taken = std::rc::Rc::new(RefCell::new(Vec::new()));
            let state = place.root.join("state");
            place.write(&turns[at]);
            let root = place.root.clone();
            let (list, from) = (taken.clone(), state.clone());
            AFTER.set(Some(Box::new(move || {
                let to = root.join(format!("killed-{at}-{}", list.borrow().len()));
                copy(&from, &to);
                list.borrow_mut().push(to);
            })));
            assert!(place.save());
            AFTER.set(None);
            for killed in taken.take() {
                kills += 1;
                let store = Store::new(&killed);
                let has = saved_file(&store);
                assert!(has == turns[at - 1] || has == turns[at], "{at}: {has}");
                let home = place.root.join("home");
                (store.save(&which(), None, &home, &place.file())).unwrap();
                assert_eq!(saved_file(&store), turns[at]);
                let saved = store.find(None, "own").unwrap().unwrap();
                let now = place.store().find(None, "own").unwrap().unwrap();
                assert_eq!(
                    form(&store, &saved, 1 << 20),
                    form(&place.store(), &now, 1 << 20)
                );
                // Nothing that is named was written over.
                for before in &saved.before {
                    let folder = store.folder_of(ProjectId(7), "claude", "own");
                    let mut text = String::new();
                    let mut content = Content::of(&folder, &before.parts, 0);
                    content.read_to_string(&mut text).unwrap();
                    assert_eq!(text, turns[3]);
                }
                assert_eq!(saved.before.len(), usize::from(at == 4));
            }
        }
        assert!(kills > 20, "{kills}");
    }

    /// As when Claude Code deleted its file after 30 days.
    #[test]
    fn what_the_agent_deleted_comes_back_and_never_over_another_one() {
        let place = Place::new("back");
        let home = place.root.join("home");
        let text = said("p1", "", "One");
        place.write(&text);
        let side = place.file().with_extension("").join("tool-results/b1.txt");
        fs::write(&side, "long").unwrap();
        place.save();
        let store = place.store();
        let saved = store.find(None, "own").unwrap().unwrap();
        fs::remove_dir_all(home.join(".claude")).unwrap();
        store.put_back(&saved, &home).unwrap();
        assert_eq!(fs::read_to_string(place.file()).unwrap(), text);
        assert_eq!(fs::read_to_string(&side).unwrap(), "long");
        // It is the same one, so nothing new is saved but its time.
        place.save();
        assert_eq!(store.find(None, "own").unwrap().unwrap().next, saved.next);

        place.write("other");
        store.put_back(&saved, &home).unwrap();
        assert_eq!(fs::read_to_string(place.file()).unwrap(), "other");

        // A part that is not what was saved comes back as nothing, and not as half of it.
        fs::remove_file(place.file()).unwrap();
        let folder = store.folder_of(ProjectId(7), "claude", "own").join(PARTS);
        let part = folder.join(name_of(saved.files[&saved.file].parts[0].part));
        let bytes = fs::read(&part).unwrap();
        fs::write(&part, &bytes[..bytes.len() - 9]).unwrap();
        store.put_back(&saved, &home).unwrap_err();
        assert_eq!(
            fs::read_dir(place.file().parent().unwrap())
                .unwrap()
                .count(),
            1
        );

        // Nor does a name lead out of the folder.
        let mut strange = saved.clone();
        strange.file = "agent/../../../out.jsonl".to_owned();
        let kept = saved.files[&saved.file].clone();
        strange.files.insert(strange.file.clone(), kept);
        store.put_back(&strange, &home).unwrap_err();
    }

    /// The file is safe, also when nobody can read it yet.
    #[test]
    fn a_file_that_kea_cannot_read_is_saved_all_the_same() {
        let place = Place::new("unknown");
        let first = said("p1", "", "One");
        place.write(&first);
        place.save();
        let store = place.store();
        let newer = first.clone() + "{\"type\":\"user\",\"uuid\":\"p2\"}\n";
        place.write(&newer);
        place.save();
        let saved = store.find(None, "own").unwrap().unwrap();
        assert_eq!(saved_file(&store), newer);
        assert!(Store::form_lacks(&saved).unwrap().contains("line 2"));
        assert!(form(&store, &saved, 1 << 20).contains("One"));
        // A list of a newer Kea is not touched.
        let list = store.folder_of(ProjectId(7), "claude", "own").join(LIST);
        fs::write(&list, "{\"saved\":2}").unwrap();
        let home = place.root.join("home");
        let again = store.save(&which(), None, &home, &place.file());
        assert!(matches!(again, Err(Trouble::Newer)));
        assert_eq!(fs::read_to_string(&list).unwrap(), "{\"saved\":2}");
        // One that is damaged is put aside, and no part that it can name is written over.
        fs::write(&list, "{\"sav").unwrap();
        place.save();
        assert_eq!(saved_file(&store), newer);
        let now = store.find(None, "own").unwrap().unwrap();
        assert!(now.files[&now.file].parts[0].part >= saved.next);
    }
}
