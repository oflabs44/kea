//! The saved conversations on this disk: `conversations/<project>/<agent>-<ID>/` in the folder of the profile. The
//! protocol describes the files, because they stay for years and other computers get the same ones.
//!
//! - `project.json` beside them says whose they are ([`Whose`]), because the number of a project does not stay.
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
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use kea_protocol::hello::MachineId;
use kea_protocol::state::{Place, Project, ProjectId, ProjectKey};
use kea_protocol::text::Text;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::claude::{self, Index, MOST_OUTPUT, Unreadable};
use crate::file;
use crate::model::HIGHEST;
use crate::resume::{KEEPS, Keeps};

/// In the folder of the profile.
const FOLDER: &str = "conversations";
const LIST: &str = "conversation.json";
const PARTS: &str = "parts";
const PROJECT: &str = "project.json";
/// Behind the ID in the name of a folder, for a second conversation with the same one. Nobody makes one yet.
const SECOND: char = '+';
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

/// Whose the conversations in a folder are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Whose {
    /// Of a project that is only on this computer.
    Local {
        machine: MachineId,
        project: ProjectId,
    },
    /// Of one in the account of the person.
    Account {
        /// Another one when it left the account and came back.
        id: String,
        /// Where it was made, as [`ProjectKey::local`] has it. That stays. `None`: the account did not say it yet.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        made: Option<String>,
    },
    /// Of one on another computer, which started something here. Only an older Kea wrote it: the next name of the folder
    /// replaces it, and what the project had with another number is found by it.
    Guest {
        machine: MachineId,
        project: ProjectId,
        /// Its ID there. `None`: it is local on that computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
}

impl Whose {
    /// Of a project in the account: its ID there, and where it was made.
    fn in_account(&self) -> Option<(&str, Option<String>)> {
        match self {
            Whose::Local { .. } | Whose::Guest { account: None, .. } => None,
            Whose::Account { id, made } => Some((id, made.clone())),
            Whose::Guest {
                machine,
                project,
                account: Some(id),
            } => Some((id, Some(ProjectKey::local(machine, *project).into()))),
        }
    }

    /// Whether both are the same project. What was said in a local one is never of one in the account, also not when that
    /// is a copy of it from before.
    fn is(&self, other: &Whose) -> bool {
        match (self.in_account(), other.in_account()) {
            (Some((id, made)), Some((other, same))) => {
                id == other || made.is_some() && made == same
            }
            (None, None) => self == other,
            _ => false,
        }
    }
}

/// A project, and whose its conversations are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub id: ProjectId,
    pub name: String,
    pub whose: Whose,
    /// All that are in Kea now. The folder of each is only its own: a project that left the account can stay here while the
    /// same one comes again.
    pub here: Vec<ProjectId>,
}

impl Named {
    pub fn of(all: &[Arc<Project>], project: &Project, machine: &MachineId) -> Named {
        let whose = match &project.place {
            Place::Cloud { id } => Whose::Account {
                id: id.clone(),
                made: None,
            },
            Place::Local => Whose::Local {
                machine: machine.clone(),
                project: project.id,
            },
        };
        Named {
            id: project.id,
            name: project.name.clone(),
            whose,
            here: all.iter().map(|one| one.id).collect(),
        }
    }
}

/// What `project.json` has.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct OfProject {
    /// The version.
    saved: u32,
    whose: Whose,
    /// At the last save, for a person who finds these files.
    name: String,
}

/// What `conversation.json` has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// The version.
    saved: u32,
    /// Its folder.
    #[serde(skip)]
    place: PathBuf,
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
    /// Files of the agent that Kea could not read at the last save, and why.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    without: BTreeMap<String, String>,
}

/// One that is there, and cannot be read.
#[derive(Debug)]
pub struct Unread {
    place: PathBuf,
    pub agent: String,
    pub id: String,
    /// When its list was written, in seconds since 1970.
    pub at: u64,
    pub why: Trouble,
}

/// What a save did.
#[derive(Debug, Default, PartialEq)]
pub struct Done {
    pub is_new: bool,
    /// So many parts are found lost now, and nothing has them any more.
    pub lost: usize,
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
    /// Of the packed part, as the hash is.
    size: u64,
    sha256: String,
    /// The hash of the file from its beginning until there.
    file_sha256: String,
    /// The disk does not have it any more, and neither does the agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    lost: bool,
}

impl Part {
    /// Whether the disk still has it. To read all of them takes too long, so only the size counts.
    fn is_in(&self, parts: &Path) -> bool {
        let about = fs::symlink_metadata(parts.join(name_of(self.part)));
        about.is_ok_and(|about| about.is_file() && about.len() == self.size)
    }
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

    fn is_in(&self, parts: &Path) -> bool {
        self.parts.iter().all(|part| part.is_in(parts))
    }
}

impl Saved {
    /// The bytes that the agent wrote, and those that they take here with all else.
    pub fn sizes(&self) -> (u64, u64) {
        let own = self
            .files
            .iter()
            .filter(|(name, _)| name.starts_with(OF_AGENT));
        (
            own.map(|(_, kept)| kept.len()).sum(),
            self.parts().map(|part| part.size).sum(),
        )
    }

    fn parts(&self) -> impl Iterator<Item = &Part> {
        let before = self.before.iter().flat_map(|before| &before.parts);
        (self.files.values().flat_map(|kept| &kept.parts)).chain(before)
    }

    /// Whether a part went away that nobody knows of yet.
    pub fn has_lost(&self) -> bool {
        let folder = self.place.join(PARTS);
        self.parts().any(|part| !part.lost && !part.is_in(&folder))
    }

    /// What of the agent's conversation is not here.
    pub fn lacks(&self) -> Option<String> {
        let lost = self.parts().any(|part| part.lost);
        let lost = lost.then(|| "the disk lost a part of it".to_owned());
        let form = self.form.missing.as_ref();
        let form = form.map(|why| format!("'show' does not have all of it: {why}"));
        let without = self.without.iter().map(|(name, why)| {
            let name = name.rsplit('/').next().unwrap_or(name);
            format!("the file {name} is not saved: {why}")
        });
        let all: Vec<_> = lost.into_iter().chain(form).chain(without).collect();
        (!all.is_empty()).then(|| all.join(". "))
    }

    /// Whether another one has this ID too, and came first.
    pub fn is_second(&self) -> bool {
        let name = self.place.file_name().unwrap_or_default();
        name.to_string_lossy().contains(SECOND)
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
        which(&self.place, &self.agent, &self.id)
    }
}

impl Unread {
    pub fn which(&self) -> Option<Which> {
        which(&self.place, &self.agent, &self.id)
    }
}

fn which(place: &Path, agent: &str, id: &str) -> Option<Which> {
    Some(Which {
        project: ProjectId(number_of(place.parent()?)?),
        agent: keeps(agent)?.agent,
        id: id.to_owned(),
    })
}

/// Of the folder of a project.
fn number_of(folder: &Path) -> Option<u64> {
    folder.file_name()?.to_str()?.parse().ok()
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
    /// Two at the same time could write one file: whose a folder is, or what comes back to an agent.
    alone: Arc<Mutex<()>>,
}

impl Store {
    pub fn new(profile: &Path) -> Store {
        let folder = profile.join(FOLDER);
        Store {
            folder,
            alone: Arc::default(),
        }
    }

    /// The highest number of a project that has something here. A new project must not get the conversations of an old one,
    /// also when the state is lost, or somebody put an older one back.
    pub fn highest_project(&self) -> u64 {
        let folders = self.projects().into_iter();
        let numbers = folders.filter_map(|one| number_of(&one));
        // No server made a folder with a higher one.
        let numbers = numbers.filter(|number| *number < HIGHEST);
        numbers.max().unwrap_or(0)
    }

    /// The folder of each project.
    fn projects(&self) -> Vec<PathBuf> {
        let folders = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let folders = folders.map(|folder| folder.path());
        folders.filter(|one| number_of(one).is_some()).collect()
    }

    fn own(&self, project: ProjectId) -> PathBuf {
        self.folder.join(project.0.to_string())
    }

    /// Of this project now. Where it was made, the account said before, and only the folder knows it.
    fn whose(&self, project: &Named) -> Whose {
        match (&project.whose, whose_is(&self.own(project.id))) {
            (Whose::Account { id, made: None }, Some(Whose::Account { id: same, made }))
                if *id == same =>
            {
                Whose::Account { id: same, made }
            }
            (whose, _) => whose.clone(),
        }
    }

    /// Its folder, and those that it had with another number.
    fn folders_of(&self, project: &Named) -> Vec<PathBuf> {
        let others = self.left(project, &self.whose(project));
        [vec![self.own(project.id)], others].concat()
    }

    /// The other folders of the same project, and of none that is in Kea now.
    fn left(&self, project: &Named, whose: &Whose) -> Vec<PathBuf> {
        let is_left = |one: &PathBuf| {
            let number = number_of(one).map(ProjectId);
            number.is_some_and(|number| number != project.id && !project.here.contains(&number))
        };
        let is_it = |one: &PathBuf| whose_is(one).is_some_and(|other| other.is(whose));
        let all = self.projects().into_iter();
        all.filter(is_left).filter(is_it).collect()
    }

    pub fn has_folder(&self, project: ProjectId) -> bool {
        self.own(project).is_dir()
    }

    /// Writes down whose its folder is, before something of it is saved, and when that changes.
    pub fn name(&self, project: &Named) -> Result<(), Trouble> {
        let _alone = self.alone.lock().unwrap_or_else(PoisonError::into_inner);
        let own = self.own(project.id);
        let now = OfProject {
            saved: VERSION,
            whose: self.whose(project),
            name: project.name.clone(),
        };
        let old = match json::<OfProject>(&own.join(PROJECT)) {
            Ok(old) => old,
            Err(Trouble::Damaged(_)) => None,
            Err(why) => return Err(why),
        };
        if old.as_ref() == Some(&now) {
            return Ok(());
        }
        make(&own)?;
        // Those that it had with another number go with it. Its own is last: until then, the next time does it again.
        let others = old.map_or_else(Vec::new, |old| self.left(project, &old.whose));
        let bytes = serde_json::to_vec(&now).expect("it has only string keys");
        for folder in others.into_iter().chain([own.clone()]) {
            file::swap(&folder, PROJECT, &bytes)?;
            wrote();
        }
        Ok(())
    }

    /// How many of this project are saved.
    pub fn count(&self, project: &Named) -> usize {
        self.all(Some(project)).len()
    }

    /// Deletes all that is saved of a project that goes, also what it had with another number. What another project has
    /// of the same conversation stays there. After an error, the next time goes on.
    pub fn delete(&self, project: &Named) -> Result<(), Trouble> {
        let _alone = self.alone.lock().unwrap_or_else(PoisonError::into_inner);
        for folder in self.folders_of(project) {
            if !folder.exists() {
                continue;
            }
            // A newer Kea can have more there than this one knows.
            if let Err(why @ Trouble::Newer) = json::<OfProject>(&folder.join(PROJECT)) {
                return Err(why);
            }
            // Last, because it says whose the rest is.
            for one in fs::read_dir(&folder)? {
                let one = one?;
                if one.file_name() != PROJECT {
                    match one.file_type()?.is_dir() {
                        true => fs::remove_dir_all(one.path())?,
                        false => fs::remove_file(one.path())?,
                    }
                }
            }
            fs::remove_dir_all(&folder)?;
        }
        Ok(())
    }

    /// The one of these projects that a saved conversation belongs to.
    pub fn project_with(&self, saved: &Saved, all: &[Named]) -> Option<ProjectId> {
        let folder = saved.place.parent()?;
        let is_own = |project: &&Named| self.own(project.id) == folder;
        let is_it = |project: &&Named| self.folders_of(project).iter().any(|one| one == folder);
        let found = all.iter().find(is_own).or_else(|| all.iter().find(is_it));
        found.map(|project| project.id)
    }

    /// Of one project, or of all of them.
    pub fn all(&self, project: Option<&Named>) -> Vec<Result<Saved, Unread>> {
        let projects = project.map_or_else(|| self.projects(), |one| self.folders_of(one));
        let folders = projects.into_iter();
        let folders = folders.flat_map(|one| fs::read_dir(one).into_iter().flatten().flatten());
        let one = |place: PathBuf| {
            let why = match read(&place) {
                Ok(saved) => return saved.map(Ok),
                Err(why) => why,
            };
            let (agent, id) = place.file_name()?.to_str()?.split_once('-')?;
            let written = place.join(LIST).metadata().ok();
            Some(Err(Unread {
                agent: agent.to_owned(),
                id: id.split(SECOND).next()?.to_owned(),
                at: written
                    .and_then(|about| modified(&about))
                    .map_or(0, |(at, _)| at),
                why,
                place,
            }))
        };
        folders.filter_map(|folder| one(folder.path())).collect()
    }

    /// The conversation with this ID that was saved last, in one project or in any.
    pub fn find(&self, project: Option<&Named>, id: &str) -> Result<Option<Saved>, Trouble> {
        let projects = project.map_or_else(|| self.projects(), |one| self.folders_of(one));
        let (mut newest, mut trouble) = (None::<Saved>, None);
        for project in projects {
            for keeps in &KEEPS {
                match read(&project.join(format!("{}-{id}", keeps.agent))) {
                    Ok(Some(found)) => {
                        if newest.as_ref().is_none_or(|newest| newest.at < found.at) {
                            newest = Some(found);
                        }
                    }
                    Ok(None) => {}
                    Err(why) => trouble = Some(why),
                }
            }
        }
        match (newest, trouble) {
            (None, Some(why)) => Err(why),
            (newest, _) => Ok(newest),
        }
    }

    /// Where this conversation is, or will be. One that the project had with another number goes on there.
    fn folder_for(&self, which: &Which, project: Option<&Named>) -> PathBuf {
        let name = format!("{}-{}", which.agent, which.id);
        let own = self.own(which.project).join(&name);
        let folders = project.map_or_else(Vec::new, |project| self.folders_of(project));
        let mut folders = folders.into_iter().map(|folder| folder.join(&name));
        folders
            .find(|folder| folder.join(LIST).exists())
            .unwrap_or(own)
    }

    /// Saves what is new since the last time, and looks if all from before is still there. `project`: `None` when this
    /// server never had it, and only its folder is here. `file`: the one of the agent, in the folder where it keeps them. `None`: it has none.
    pub fn save(
        &self,
        which: &Which,
        project: Option<&Named>,
        home: &Path,
        file: Option<&Path>,
    ) -> Result<Done, Trouble> {
        let Some(file) = file else {
            let folder = self.folder_for(which, project);
            return match read(&folder) {
                Ok(Some(before)) => finish(&before.clone(), before, &folder),
                Err(why @ Trouble::Disk(_)) => Err(why),
                // Whoever looks at the list sees it.
                Ok(None) | Err(Trouble::Newer | Trouble::Damaged(_)) => Ok(Done::default()),
            };
        };
        let keeps = keeps(which.agent).ok_or(Trouble::Damaged("an unknown agent"))?;
        let own = file.strip_prefix(home.join(keeps.folder)).ok();
        let own = own.and_then(|own| Some(format!("{OF_AGENT}{}", own.to_str()?)));
        let own = own.ok_or_else(|| io::Error::other("the file is in no folder of the agent"))?;
        // Before anything is written: without it, there is nothing to save.
        let main = claude::open(file, 0)?;
        // Before it looks for the folder: when it is another one's now, the older ones of it would not be found.
        if let Some(project) = project {
            self.name(project)?;
        }
        let folder = self.folder_for(which, project);
        let before = match read(&folder) {
            Ok(Some(saved)) => saved,
            Ok(None) => begin(&folder, which, &own, 1)?,
            Err(Trouble::Damaged(_)) => {
                // Until the new one takes its place, the damaged one stays there too.
                let aside = format!("{LIST}.broken-{}", file::random()?);
                fs::hard_link(folder.join(LIST), folder.join(aside))?;
                begin(&folder, which, &own, highest_part(&folder) + 1)?
            }
            Err(why) => return Err(why),
        };
        let mut now = before.clone();
        now.file = own;
        let mut writes = Writes {
            folder: folder.join(PARTS),
            next: now.next,
        };
        if let Err(why) = collect(&mut now, &mut writes, (keeps, file, main)) {
            writes.take_back(before.next);
            return Err(why);
        }
        now.next = writes.next;
        if now != before {
            now.at = seconds();
        }
        file::sync(&File::open(&writes.folder)?)?;
        wrote();
        finish(&before, now, &folder)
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
        let mut bytes = Vec::new();
        let read = Content::of(&saved.place, parts, at)
            .take(most as u64)
            .read_to_end(&mut bytes);
        read.map_err(|why| match parts.iter().any(|part| part.lost) {
            true => LOST,
            false => why.into(),
        })?;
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
        let _alone = self.alone.lock().unwrap_or_else(PoisonError::into_inner);
        let keeps = keeps(&saved.agent).ok_or(Trouble::Damaged("an unknown agent"))?;
        let parts = saved.place.join(PARTS);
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
            if kept.is_in(&parts) {
                let new = self
                    .draft_of(&to)
                    .ok_or(Trouble::Damaged("a strange name"))?;
                put(&new, &to, Content::of(&saved.place, &kept.parts, 0), kept)?;
            } else if *name == saved.file {
                return Err(LOST);
            }
        }
        Ok(())
    }

    /// Where a file that comes back to an agent is written first. The next server knows this name.
    fn draft_of(&self, to: &Path) -> Option<PathBuf> {
        let mut hash = Sha256::new();
        for name in [self.folder.as_os_str(), to.file_name()?] {
            hash.update(name.as_encoded_bytes());
            hash.update([0]);
        }
        Some(to.with_file_name(format!(".kea-{}", &hex(&hash)[..32])))
    }

    /// Takes away what a server that was killed left in the folders of the agents while it put something back.
    pub fn tidy(&self, saved: &Saved, home: &Path) {
        let _alone = self.alone.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(keeps) = keeps(&saved.agent) else {
            return;
        };
        let places = (saved.files.keys()).filter_map(|name| place_of(home, keeps, name));
        for new in places.filter_map(|to| self.draft_of(&to)) {
            let _ = fs::remove_file(new);
        }
    }
}

const LOST: Trouble = Trouble::Damaged("the disk lost a part of it");

/// `None`: nobody knows it, so no project finds this folder, but the one with its number.
fn whose_is(folder: &Path) -> Option<Whose> {
    let known = json::<OfProject>(&folder.join(PROJECT)).ok().flatten();
    known.map(|known| known.whose)
}

/// Marks what is lost, and writes the list when it is another one.
fn finish(before: &Saved, mut now: Saved, folder: &Path) -> Result<Done, Trouble> {
    let is_new = now != *before;
    let parts = folder.join(PARTS);
    let files = now.files.values_mut().flat_map(|kept| &mut kept.parts);
    let old = now.before.iter_mut().flat_map(|before| &mut before.parts);
    let mut lost = 0;
    for part in files.chain(old) {
        let is_lost = !part.is_in(&parts);
        lost += usize::from(is_lost && !part.lost);
        part.lost = is_lost;
    }
    if now != *before {
        write(folder, &now)?;
    }
    Ok(Done { is_new, lost })
}

/// Writes a new file as a whole, or none, and never over another one.
fn put(new: &Path, to: &Path, mut content: impl Read, kept: &Kept) -> Result<(), Trouble> {
    let folder = to.parent().ok_or(Trouble::Damaged("a strange name"))?;
    make(folder)?;
    let written = (|| {
        // Another program can write in this folder too. So only a new file, and never one behind a link.
        match fs::remove_file(new) {
            Err(why) if why.kind() != ErrorKind::NotFound => return Err(why.into()),
            _ => {}
        }
        let mut file = (OpenOptions::new().write(true).create_new(true))
            .mode(0o600)
            .open(new)?;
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
            .is_none_or(|last| last.file_sha256 == hex(&hash));
        if !is_it {
            return Err(Trouble::Damaged("a part is another one"));
        }
        file::sync(&file)?;
        wrote();
        // Not `rename`, which takes the place of what is there.
        match fs::hard_link(new, to) {
            Err(why) if why.kind() != ErrorKind::AlreadyExists => Err(why.into()),
            _ => Ok(()),
        }
    })();
    let _ = fs::remove_file(new);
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
    let saved = json::<Saved>(&folder.join(LIST))?;
    Ok(saved.map(|saved| Saved {
        place: folder.to_owned(),
        ..saved
    }))
}

fn json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, Trouble> {
    #[derive(Deserialize)]
    struct Version {
        saved: u32,
    }
    let bytes = match fs::read(path) {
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
        place: folder.to_owned(),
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
        without: BTreeMap::new(),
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

/// The parts of a file now.
struct Followed {
    parts: Vec<Part>,
    /// So many of those from before still are its beginning.
    same: usize,
}

impl Writes {
    /// `hash`: of the file until the end of this part.
    fn part(&mut self, bytes: &[u8], until: u64, hash: &Sha256) -> io::Result<Part> {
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
        Ok(Part {
            part,
            until,
            size: packed.len() as u64,
            sha256: hex(&Sha256::new_with_prefix(&packed)),
            file_sha256: hex(hash),
            lost: false,
        })
    }

    /// The disk is full, or something else is wrong: what no list names gives its room back.
    fn take_back(&self, from: u64) {
        for part in from..self.next {
            let _ = fs::remove_file(self.folder.join(name_of(part)));
        }
    }

    /// Compares a file with its parts from before, and writes what is new, and what the disk lost. `open`: the file from
    /// this byte on.
    fn follow<R: Read>(
        &mut self,
        old: &[Part],
        open: impl Fn(u64) -> io::Result<R>,
    ) -> io::Result<Followed> {
        let (mut parts, mut bytes) = (Vec::new(), Vec::new());
        let (mut hash, mut at) = (Sha256::new(), 0);
        let mut reader = open(0)?;
        for part in old {
            let mut now = hash.clone();
            let read = io::copy(
                &mut (&mut reader).take(part.until - at),
                &mut Hashing(&mut now),
            )?;
            if at + read < part.until || hex(&now) != part.file_sha256 {
                reader = open(at)?;
                break;
            }
            if part.is_in(&self.folder) {
                parts.push(part.clone());
            } else {
                bytes.clear();
                (open(at)?.take(part.until - at)).read_to_end(&mut bytes)?;
                hash.update(&bytes);
                if hex(&hash) != part.file_sha256 {
                    return Err(io::Error::other("the file changed while Kea read it"));
                }
                parts.push(self.part(&bytes, part.until, &hash)?);
                reader = open(part.until)?;
            }
            (hash, at) = (now, part.until);
        }
        let same = parts.len();
        loop {
            bytes.clear();
            (&mut reader).take(MOST_PART).read_to_end(&mut bytes)?;
            if bytes.is_empty() {
                return Ok(Followed { parts, same });
            }
            hash.update(&bytes);
            at += bytes.len() as u64;
            parts.push(self.part(&bytes, at, &hash)?);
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
    let beside = own.rsplit_once('.').map_or(&*own, |(name, _)| name);
    let outputs = format!("{beside}/tool-results/");
    let folder = path.with_extension("");
    let mut sides = Sides::default();
    if fs::symlink_metadata(&folder).is_ok_and(|about| about.is_dir()) {
        sides.look(&folder, beside, 0);
    }
    now.without = sides.without;
    for (name, path) in sides.files {
        let file = match claude::open(&path, libc::O_NOFOLLOW) {
            Ok(file) => file,
            Err(why) if why.kind() == ErrorKind::NotFound => continue,
            Err(why) => {
                now.without.insert(name, why.to_string());
                continue;
            }
        };
        let has_lines = path
            .extension()
            .is_some_and(|ending| ending == keeps.ending);
        keep(now, writes, (name, &file, has_lines))?;
    }
    let len = keep(now, writes, (own, &main, true))?;
    let is_whole =
        |(name, kept): (&String, &Kept)| name.starts_with(OF_AGENT) || kept.is_in(&writes.folder);
    if now.files == before && now.form.missing.is_none() && now.files.iter().all(is_whole) {
        return Ok(());
    }
    // What the agent deleted since is still in the form.
    let (place, files) = (now.place.clone(), now.files.clone());
    let outputs = move |name: &str| {
        let kept = files.get(&format!("{outputs}{name}"))?;
        let mut bytes = Vec::new();
        let content = Content::of(&place, &kept.parts, 0);
        content.take(MOST_OUTPUT).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };
    let index = match Index::of(path, Some(len)) {
        Ok(index) => index.or_saved(Box::new(outputs)),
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

/// The files beside a conversation, each with its name here.
#[derive(Default)]
struct Sides {
    files: Vec<(String, PathBuf)>,
    /// What cannot be read, and why.
    without: BTreeMap<String, String>,
}

impl Sides {
    /// All files in this folder, also in those that are in it. A link can lead to anything, so none counts.
    fn look(&mut self, folder: &Path, name: &str, depth: usize) {
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(why) if why.kind() == ErrorKind::NotFound => return,
            Err(why) => {
                self.without.insert(name.to_owned(), why.to_string());
                return;
            }
        };
        for entry in entries.flatten() {
            let (own, kind) = (entry.file_name(), entry.file_type());
            let name = format!("{name}/{}", own.to_string_lossy());
            let is_folder = match kind {
                Ok(kind) if kind.is_file() => false,
                Ok(kind) if kind.is_dir() => true,
                _ => continue,
            };
            if own.to_str().is_none() {
                self.without.insert(name, "its name is no text".to_owned());
            } else if !is_folder {
                self.files.push((name, entry.path()));
            } else if depth < DEEPEST {
                self.look(&entry.path(), &name, depth + 1);
            } else {
                self.without.insert(name, "it is too deep".to_owned());
            }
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
    let is_same = old.modified == modified && old.len() == len && old.is_in(&writes.folder);
    if now.files.contains_key(&name) && is_same {
        return Ok(len);
    }
    let open = |from: u64| {
        let mut file = file;
        file.seek(SeekFrom::Start(from))?;
        Ok(file.take(len.saturating_sub(from)))
    };
    let Followed { parts, same } = writes.follow(&old.parts, open)?;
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
    let Followed { parts, same } = match writes.follow(&old, open) {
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
    let mut pictures = (now.files.iter()).filter(|(name, _)| name.starts_with(PICTURES));
    let has_all = pictures.all(|(_, kept)| kept.is_in(&writes.folder));
    // The pictures of what is before it are there already.
    let known = same.checked_sub(1).filter(|_| has_all);
    let known = known.map_or(0, |last| old[last].until);
    let steps = with_pictures.into_inner().into_iter();
    for (step, _) in steps.filter(|(_, until)| *until > known) {
        let pictures = match index.pictures(step) {
            Ok(pictures) => pictures,
            Err(why) => return lacks(now, why),
        };
        for (name, bytes) in pictures {
            let name = format!("{PICTURES}{name}");
            let old = now.files.get(&name);
            if old.is_some_and(|old| old.is_in(&writes.folder)) {
                continue;
            }
            let Followed { parts, .. } = writes.follow(&[], |_| Ok(&bytes[..]))?;
            let modified = None;
            now.files.insert(name, Kept { modified, parts });
        }
    }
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
                .save(&which(), Some(&shop()), &home, Some(&self.file()))
                .unwrap()
                .is_new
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

    fn shop() -> Named {
        named(7, local(7), &[7])
    }

    /// `here`: those that are in Kea now.
    fn named(id: u64, whose: Whose, here: &[u64]) -> Named {
        Named {
            id: ProjectId(id),
            name: "shop".to_owned(),
            whose,
            here: here.iter().copied().map(ProjectId).collect(),
        }
    }

    /// The computer with these tests, and another one.
    const HERE: &str = "11111111111111111111111111111111";
    const THERE: &str = "22222222222222222222222222222222";

    fn machine(id: &str) -> MachineId {
        MachineId::try_from(id.to_owned()).unwrap()
    }

    /// Where a project was made, as the account says it.
    fn made(id: &str, project: u64) -> Option<String> {
        Some(ProjectKey::local(&machine(id), ProjectId(project)).into())
    }

    fn local(project: u64) -> Whose {
        Whose::Local {
            machine: machine(HERE),
            project: ProjectId(project),
        }
    }

    fn account(id: &str, made: Option<String>) -> Whose {
        Whose::Account {
            id: id.to_owned(),
            made,
        }
    }

    fn guest(project: u64, account: Option<&str>) -> Whose {
        Whose::Guest {
            machine: machine(THERE),
            project: ProjectId(project),
            account: account.map(str::to_owned),
        }
    }

    fn finds(store: &Store, project: &Named) -> bool {
        store.find(Some(project), "own").unwrap().is_some()
    }

    /// Where it is saved.
    fn place_in(store: &Store) -> PathBuf {
        store.own(ProjectId(7)).join("claude-own")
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
        let folder = place_in(store);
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
                (store.save(&which(), None, &home, Some(&place.file()))).unwrap();
                assert_eq!(saved_file(&store), turns[at]);
                let saved = store.find(None, "own").unwrap().unwrap();
                let now = place.store().find(None, "own").unwrap().unwrap();
                assert_eq!(
                    form(&store, &saved, 1 << 20),
                    form(&place.store(), &now, 1 << 20)
                );
                // Nothing that is named was written over.
                for before in &saved.before {
                    let folder = place_in(&store);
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
        let folder = place_in(&store).join(PARTS);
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

        // What a killed server left in the folder of the agent goes at the next start.
        fs::write(&part, &bytes).unwrap();
        let left = || {
            fs::read_dir(place.file().parent().unwrap())
                .unwrap()
                .count()
        };
        AFTER.set(Some(Box::new(|| panic!("killed"))));
        let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            store.put_back(&saved, &home)
        }));
        AFTER.set(None);
        assert!(killed.is_err() && left() == 2);
        place.store().tidy(&saved, &home);
        assert_eq!(left(), 1);

        // Nor does it write through a link that somebody put there.
        let other = place.root.join("other");
        fs::write(&other, "other").unwrap();
        std::os::unix::fs::symlink(&other, store.draft_of(&place.file()).unwrap()).unwrap();
        store.put_back(&saved, &home).unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "other");
        assert_eq!(fs::read_to_string(place.file()).unwrap(), text);

        // Nor does a name lead out of the folder.
        let mut strange = saved.clone();
        strange.file = "agent/../../../out.jsonl".to_owned();
        let kept = saved.files[&saved.file].clone();
        strange.files.insert(strange.file.clone(), kept);
        store.put_back(&strange, &home).unwrap_err();
    }

    fn has(store: &Store) -> Saved {
        store.find(None, "own").unwrap().unwrap()
    }

    /// What else is wrong with the files of the agent is said, and nothing from another place comes with them.
    #[test]
    fn what_is_beside_a_conversation_is_saved_or_said() {
        let place = Place::new("beside");
        place.write(&said("p1", "", "One"));
        let beside = place.file().with_extension("");
        let secret = beside.join("tool-results/b1.txt");
        fs::write(&secret, "long").unwrap();
        let allow = |mode| {
            let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
            fs::set_permissions(&secret, mode).unwrap();
        };
        allow(0);
        place.save();
        let store = place.store();
        assert!(has(&store).lacks().unwrap().contains("b1.txt"));
        allow(0o600);
        place.save();
        assert_eq!(has(&store).lacks(), None);

        // All that is behind a link is of somebody else.
        let elsewhere = place.root.join("elsewhere");
        fs::rename(&beside, &elsewhere).unwrap();
        fs::write(elsewhere.join("other.txt"), "other").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &beside).unwrap();
        place.write(&(said("p1", "", "One") + &said("p2", "p1", "Two")));
        place.save();
        let saved = has(&store);
        assert!(!saved.files.keys().any(|name| name.ends_with("other.txt")));
    }

    /// All have the same number of the same computer, and that says nothing.
    #[test]
    fn what_was_said_in_a_local_project_is_never_of_one_in_the_account() {
        let made = || made(THERE, 3);
        let own = Whose::Local {
            machine: machine(THERE),
            project: ProjectId(3),
        };
        let of_local = [own, guest(3, None)];
        let of_account = [
            account("first", made()),
            account("second", made()),
            guest(3, Some("first")),
            guest(3, Some("third")),
        ];
        for one in &of_local {
            assert!(
                of_account
                    .iter()
                    .all(|other| !one.is(other) && !other.is(one))
            );
        }
        assert!(!of_local[0].is(&of_local[1]) && !of_local[1].is(&of_local[0]));
        for one in &of_account {
            assert!(of_account.iter().all(|other| one.is(other)));
        }
        assert!(!account("first", None).is(&account("second", None)));
    }

    /// It gets another number and another ID in the account, and only where it was made stays the same.
    #[test]
    fn a_project_that_comes_back_finds_its_own_and_a_local_one_keeps_it() {
        let place = Place::new("whose");
        place.write(&said("p1", "", "One"));
        place.save();
        let store = place.store();
        let made = || made(THERE, 3);
        store
            .name(&named(7, account("first", made()), &[7]))
            .unwrap();
        // The account did not say it again yet.
        store.name(&named(7, account("first", None), &[7])).unwrap();
        let back = named(9, account("second", made()), &[9]);
        assert!(finds(&store, &back));
        let other = named(9, account("second", self::made(HERE, 7)), &[9]);
        assert!(!finds(&store, &other));
        assert_eq!(
            store.project_with(&has(&store), std::slice::from_ref(&back)),
            Some(ProjectId(9))
        );
        // It goes on where it is, and is not there twice.
        place.write(&(said("p1", "", "One") + &said("p2", "p1", "Two")));
        let which = Which {
            project: ProjectId(9),
            ..which()
        };
        let home = place.root.join("home");
        store
            .save(&which, Some(&back), &home, Some(&place.file()))
            .unwrap();
        assert_eq!(store.all(None).len(), 1);
        assert!(saved_file(&store).contains("Two"));
        // Somebody here kept it for themselves, so what it had goes with it, and no other one finds it.
        store.name(&back).unwrap();
        let own = named(9, local(9), &[9]);
        (store.save(&which, Some(&own), &home, Some(&place.file()))).unwrap();
        assert_eq!(store.all(None).len(), 1);
        assert!(finds(&store, &own));
        assert!(!finds(&store, &named(11, account("third", made()), &[11])));
    }

    /// One update of the account says both: a project that stays here is not in it any more, and it is there again.
    #[test]
    fn two_projects_of_one_place_never_share_a_folder() {
        let place = Place::new("twins");
        place.write(&said("p1", "", "One"));
        place.save();
        let store = place.store();
        let named = |id, whose| named(id, whose, &[7, 9]);
        let made = || made(THERE, 3);
        store.name(&named(7, account("first", made()))).unwrap();
        let back = named(9, account("second", made()));
        store.name(&back).unwrap();
        assert!(!finds(&store, &back), "it is of the one that stayed");
        let stays = named(7, local(7));
        store.name(&stays).unwrap();
        assert!(finds(&store, &stays) && !finds(&store, &back));
        assert_eq!(whose_is(&store.own(ProjectId(9))), Some(back.whose));
    }

    /// An older Kea had a place there for a project of another computer, and one before it with another number.
    #[test]
    fn an_old_place_for_guests_keeps_what_was_said_there_as_a_local_project() {
        let place = Place::new("guests");
        place.write(&said("p1", "", "One"));
        place.save();
        let store = place.store();
        store.name(&named(7, guest(3, None), &[7])).unwrap();
        store.name(&named(9, guest(3, None), &[9])).unwrap();
        fs::create_dir_all(store.own(ProjectId(9))).unwrap();
        let now = named(9, local(9), &[9]);
        store.name(&now).unwrap();
        assert!(finds(&store, &now));
        assert_eq!(whose_is(&store.own(ProjectId(7))), Some(local(9)));
    }

    /// It became local, somebody said something, and it was gone before the save.
    #[test]
    fn what_is_saved_after_its_project_is_gone_is_of_what_that_was_last() {
        let place = Place::new("gone");
        place.write(&said("p1", "", "One"));
        let store = place.store();
        let made = || made(HERE, 7);
        store
            .name(&named(7, account("first", made()), &[7]))
            .unwrap();
        let (home, gone) = (place.root.join("home"), named(7, local(7), &[]));
        (store.save(&which(), Some(&gone), &home, Some(&place.file()))).unwrap();
        assert_eq!(whose_is(&store.own(ProjectId(7))), Some(local(7)));
        assert!(!finds(&store, &named(9, account("second", made()), &[9])));
    }

    #[test]
    fn a_long_output_that_the_agent_deleted_stays_in_the_form() {
        let place = Place::new("output");
        let long = place.file().with_extension("").join("tool-results/b1.txt");
        fs::write(&long, "the whole output").unwrap();
        let uses = json!({
            "type": "assistant", "uuid": "a1", "parentUuid": "p1", "message": {
                "id": "m", "model": "m", "content": [{ "type": "tool_use", "id": "t1", "name": "Bash", "input": {} }]
            }
        });
        let result = json!({
            "type": "user", "uuid": "r1", "parentUuid": "a1",
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "<persisted-output>th" }] },
            "toolUseResult": { "persistedOutputPath": "/x/b1.txt", "persistedOutputSize": 16 }
        });
        let first = format!("{}{uses}\n{result}\n", said("p1", "", "One"));
        place.write(&first);
        place.save();
        fs::remove_file(&long).unwrap();
        place.write(&(first + &said("p2", "r1", "Two")));
        place.save();
        let store = place.store();
        let form = form(&store, &has(&store), 1 << 20);
        assert!(
            form.contains("the whole output") && form.contains("Two"),
            "{form}"
        );
    }

    /// The late turns of a computer without a connection will be one. It must not take the place of the first.
    #[test]
    fn there_is_room_for_a_second_conversation_with_the_same_id() {
        let place = Place::new("second");
        place.write(&said("p1", "", "First"));
        place.save();
        let store = place.store();
        let first = place_in(&store);
        copy(&first, &first.with_file_name("claude-own+2"));
        place.write(&(said("p1", "", "First") + &said("p2", "p1", "Second")));
        place.save();
        let mut all: Vec<_> = (store.all(None).into_iter())
            .map(|one| form(&store, &one.unwrap(), 1 << 20).contains("Second"))
            .collect();
        all.sort();
        assert_eq!(all, [false, true]);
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
        assert!(saved.lacks().unwrap().contains("line 2"));
        assert!(form(&store, &saved, 1 << 20).contains("One"));
        // A list of a newer Kea is not touched.
        let list = place_in(&store).join(LIST);
        fs::write(&list, "{\"saved\":2}").unwrap();
        let home = place.root.join("home");
        let again = store.save(&which(), None, &home, Some(&place.file()));
        assert!(matches!(again, Err(Trouble::Newer)));
        assert_eq!(fs::read_to_string(&list).unwrap(), "{\"saved\":2}");
        // One that is damaged is put aside, and no part that it can name is written over.
        fs::write(&list, "{\"sav").unwrap();
        place.save();
        assert_eq!(saved_file(&store), newer);
        let now = store.find(None, "own").unwrap().unwrap();
        assert!(now.files[&now.file].parts[0].part >= saved.next);
    }

    #[test]
    fn all_of_a_project_goes_and_nothing_of_another_one() {
        let place = Place::new("delete");
        place.write(&said("p1", "", "First"));
        place.save();
        let store = place.store();
        let own = store.own(ProjectId(7));
        // With another number before, in a project of the same name, and in the copy of it in the account.
        let (old, other, remote) = (
            named(3, account("a", None), &[3]),
            named(4, local(4), &[4]),
            named(5, account("b", None), &[5]),
        );
        for project in [&old, &other, &remote] {
            copy(&own, &store.own(project.id));
            fs::remove_file(store.own(project.id).join(PROJECT)).unwrap();
            store.name(project).unwrap();
        }
        let shop = named(7, account("a", None), &[4, 5, 7]);
        store.name(&shop).unwrap();
        assert_eq!(store.count(&shop), 2);
        store.delete(&shop).unwrap();
        assert!(!own.exists() && !store.own(old.id).exists());
        assert!(finds(&store, &other) && finds(&store, &remote));
        assert!(place.file().exists(), "the agent keeps its own file");
        store.delete(&shop).unwrap();

        fs::write(store.own(other.id).join(PROJECT), "{\"saved\":2}").unwrap();
        assert!(matches!(store.delete(&other), Err(Trouble::Newer)));
        assert!(finds(&store, &other));
    }
}
