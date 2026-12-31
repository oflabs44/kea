//! The review of what changed: Git says which files, and an editor in a tab of its own goes through them (`review.lua`).
//! The state says which pane is for a review. The connection to its Neovim follows it from there ([`follow`]): so a
//! review is whole again after a restart of the editor or of the server, and each file that comes later is in it.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use ignore::WalkBuilder;
use kea_nvim::Value;
use kea_protocol::client::PickRow;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{ComparedWith, PaneId, Reviews, TabId};
use kea_protocol::text::Text;
use notify::event::ModifyKind;
use notify::{Config, EventKind, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::Notify;
use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout};

use crate::commands;
use crate::core::Core;
use crate::disk;
use crate::editor::path;
use crate::model::{PaneRef, Refusal, refuse};
use crate::nvim::{self, Nvim};
use crate::pick::changed::{self, Changed, Differs};
use crate::pick::harmless;
use crate::questions;
use crate::registry::{Answer, Registry, fields};
use crate::resume::sha256;

pub const COMPARE: &str = "editor.compare";

/// Many changes at once are one.
const TOGETHER: Duration = Duration::from_millis(300);
/// Until it looks again for a worktree that is away.
const AGAIN: Duration = Duration::from_secs(5);
/// Of what the person saw in a worktree, when nothing came to it for so long.
const FORGOTTEN: Duration = Duration::from_secs(60 * 24 * 60 * 60);

/// Two calls at once, such as of a key that somebody pressed twice, are for one tab.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fields! {
    struct Open {
        /// Where the work is: the pane of an agent, a shell, or an editor. Its folder says which repository, also when that is a worktree
        pane: PaneRef,
        /// The commit or branch to compare with. Without it: as in the review that is open, or else where this branch left the main one. `HEAD`: only what is not committed
        since: Option<String>,
        /// Only what this commit changed, as its files were then
        commit: Option<String>,
        /// Where this branch left the main one, also when the open review has another comparison
        branch: Option<bool>,
    }

    struct Opened {
        /// The pane of the review
        pane: PaneId,
        /// Its tab
        tab: TabId,
        /// How many files are different
        files: u64,
        /// The commit that they are compared with. Empty: there is none before the first one
        base: String,
    }

    struct Compare {
        /// The pane of the review, or one where the work is
        pane: PaneRef,
    }

    struct Compared {
        /// The pane of the review. Without it: the person chose nothing
        pane: Option<PaneId>,
        /// Its tab
        tab: Option<TabId>,
    }
}

pub fn add(all: &mut Registry) {
    all.add_wait(
        "editor.review",
        "Show the person what changed in the repository of a pane, in an editor in a tab of its own, with the old lines \
         between the new ones. When a review of this worktree is open, it is that one. Files that change later come into it \
         by themselves. Keys there: `]c` and `[c` for the next and the previous change, also in the next file, `]f` and \
         `[f` for the file, and `go` for its old text and back. Past its last change, a file is seen. It changes no file",
        open,
    );
    all.add_wait(
        COMPARE,
        "Ask the person what the review of a pane compares with: where the branch left the main one, only what is not \
         committed, or one commit. Only the window can call it. 'kea editor review' does the same with '--branch', \
         '--since HEAD', and '--commit'",
        compare,
    );
}

/// When the editor goes to the first file that the person did not see.
#[derive(Clone, Copy)]
enum Goes {
    Now,
    /// When it shows a file that is not in the review.
    FromElsewhere,
    Never,
}

/// The repository where a pane works.
async fn repository(core: &Core, pane: PaneId) -> Result<PathBuf, Refusal> {
    let root = changed::root_of(core, pane).await?;
    let why = "this pane works in no Git repository";
    root.ok_or_else(|| Refusal::new(Reason::Folder, why))
}

async fn open(core: Arc<Core>, args: Open) -> Result<Answer<Opened>, Refusal> {
    let beside = core.look(|model| model.resolve(&args.pane))?;
    let root = repository(&core, beside).await?;
    let with = match (args.since, args.commit, args.branch == Some(true)) {
        (None, None, false) => None,
        (Some(since), None, false) => Some(ComparedWith::Since(since)),
        // `HEAD` is another one tomorrow.
        (None, Some(commit), false) => {
            let id = changed::id_of(&core, &root, &commit).await?;
            Some(ComparedWith::Commit(id))
        }
        (None, None, true) => Some(ComparedWith::Main),
        _ => {
            let why = "give one of '--since', '--commit', and '--branch'";
            return refuse(Reason::InvalidParams, why);
        }
    };
    Ok(goes_to(&core, beside, root, with).await?.into())
}

async fn compare(core: Arc<Core>, args: Compare) -> Result<Answer<Compared>, Refusal> {
    let beside = core.look(|model| model.resolve(&args.pane))?;
    let root = repository(&core, beside).await?;
    let name = Text::from(root.clone().into_os_string());
    let is = core.look(|model| model.review_of(beside, &name));
    let is = is.map(|(_, with)| with);
    let uncommitted = ComparedWith::Since("HEAD".to_owned());
    let mut all = vec![
        (
            ComparedWith::Main,
            "Since the branch left main".to_owned(),
            None,
        ),
        (uncommitted, "Only what is not committed".to_owned(), None),
    ];
    for one in changed::commits(&core, &root).await? {
        let detail = format!("{}, {}", one.short, one.when);
        let subject = harmless(&one.subject.chars().take(300).collect::<String>());
        all.push((ComparedWith::Commit(one.id), subject, Some(detail)));
    }
    let rows = all.iter().enumerate().map(|(nth, (with, text, detail))| {
        let now = (is.as_ref() == Some(with)).then(|| "shown now".to_owned());
        let detail: Vec<_> = detail.clone().into_iter().chain(now).collect();
        PickRow {
            text: text.clone(),
            detail: (!detail.is_empty()).then(|| detail.join(", ")),
            row: Some(nth as u64 + 1),
            ..PickRow::default()
        }
    });
    let title = "What do you want to review?".to_owned();
    let Some(nth) = questions::which(&core, beside, title, rows.collect()).await? else {
        let (pane, tab) = (None, None);
        return Ok(Compared { pane, tab }.into());
    };
    let (with, ..) = all.swap_remove(nth);
    let opened = goes_to(&core, beside, root, Some(with)).await?;
    let (pane, tab) = (Some(opened.pane), Some(opened.tab));
    Ok(Compared { pane, tab }.into())
}

/// Shows the review of this repository, in the tab where it is open. `with`: `None` keeps its comparison.
async fn goes_to(
    core: &Arc<Core>,
    beside: PaneId,
    root: PathBuf,
    with: Option<ComparedWith>,
) -> Result<Opened, Refusal> {
    let _turn = TURN.lock().await;
    let name = Text::from(root.clone().into_os_string());
    let there = core.look(|model| model.review_of(beside, &name));
    let (there, was) = there.unzip();
    let with = with.or(was.clone()).unwrap_or(ComparedWith::Main);
    let differs = changed::differs(core, &root, &with).await?;
    let files = changed::texts(&differs).await?;
    // A deleted one would open as a new file.
    let is_there = files.iter().find(|(_, one)| one.kind != "deleted");
    let Some((first, _)) = is_there.or(files.first_key_value()) else {
        return refuse(Reason::InvalidParams, "nothing is different here");
    };
    let goes = match was.is_some_and(|was| was == with) {
        true => Goes::FromElsewhere,
        false => Goes::Now,
    };
    let pane = match there {
        Some(pane) => pane,
        None => {
            let first = Text::from(first.clone().into_os_string());
            commands::edit_in_tab(core.clone(), beside, first, "Review").await?
        }
    };
    let count = files.len() as u64;
    let asks = for_neovim(core, pane, &root, files, goes, &with).await;
    let reviews = Reviews { root: name, with };
    let tab = core.act(|draft| draft.model.show_review(pane, reviews.clone()))?;
    let (_, editor) = commands::the_editor_of(core, &PaneRef::Id(pane)).await?;
    editor.asks_only("review", asks).await?;
    Ok(Opened {
        pane,
        tab,
        files: count,
        base: differs.base,
    })
}

/// For `review` of `review.lua`.
async fn for_neovim(
    core: &Core,
    pane: PaneId,
    root: &Path,
    files: BTreeMap<PathBuf, Changed>,
    goes: Goes,
    with: &ComparedWith,
) -> Vec<Value> {
    let name = |file: &Path| path(Text::from(file.as_os_str().to_owned()));
    let (profile, of) = (core.starter.folder.clone(), root.to_owned());
    let seen = disk::look(move || seen_folder(&profile, &of)).await;
    let files = files.into_iter().map(|(file, one)| {
        let old = one.old.map_or(Value::Nil, Value::Binary);
        let mut all = vec![name(&file), one.kind.into(), one.id.into(), old];
        if let Some(new) = one.new {
            all.extend([new.id.into(), Value::Binary(new.text)]);
        }
        Value::Array(all)
    });
    let goes = match goes {
        Goes::Now => "now",
        Goes::FromElsewhere => "from_elsewhere",
        Goes::Never => "never",
    };
    vec![
        pane.0.into(),
        name(root),
        // Without it, Neovim remembers until it ends.
        seen.flatten().map_or(Value::Nil, |seen| name(&seen)),
        files.collect(),
        goes.into(),
        words(with).into(),
    ]
}

/// For the header, and another one for each comparison. Empty: it is the usual one.
fn words(with: &ComparedWith) -> String {
    match with {
        ComparedWith::Main => String::new(),
        ComparedWith::Since(name) if name == "HEAD" => "not committed".to_owned(),
        ComparedWith::Since(name) => {
            format!(
                "since {}",
                harmless(&name.chars().take(40).collect::<String>())
            )
        }
        ComparedWith::Commit(id) => format!("commit {}", id.get(..7).unwrap_or(id)),
    }
}

/// The folder where Neovim writes down what the person saw in this worktree. It is Kea's own, because a review changes
/// nothing in a repository, and not in the state, because these are whole texts.
fn seen_folder(profile: &Path, root: &Path) -> Option<PathBuf> {
    let all = profile.join("seen");
    crate::private_folder(&all).ok()?;
    let own = all.join(sha256(&[root.as_os_str().as_bytes()]));
    let is_old = |about: fs::Metadata| {
        let changed = about.modified().ok()?;
        Some(SystemTime::now().duration_since(changed).ok()? > FORGOTTEN)
    };
    for one in fs::read_dir(&all).ok()?.flatten() {
        if one.path() != own && one.metadata().ok().and_then(is_old) == Some(true) {
            let _ = fs::remove_dir_all(one.path());
        }
    }
    crate::private_folder(&own).ok()?;
    Some(own)
}

/// Gives this Neovim all files of a review, and again when others are different. It ends with the connection to the
/// Neovim, or with the review.
pub async fn follow(core: Arc<Core>, nvim: Nvim, pane: PaneId, reviews: Reviews) {
    let root = crate::pick::path(&reviews.root);
    let wake = Arc::new(Notify::new());
    let mut eyes = Eyes::new(wake.clone());
    let mut known: Option<Differs> = None;
    loop {
        let began = Instant::now();
        // First, or a file that comes between the two is in neither.
        eyes = eyes.look(root.clone()).await;
        let now = changed::differs(&core, &root, &reviews.with).await;
        let is_away = now.as_ref().is_err_and(|why| why.reason != Reason::NoRoom);
        if let Ok(now) = now
            && !known.as_ref().is_some_and(|known| known.is_like(&now))
            && let Ok(files) = changed::texts(&now).await
        {
            let asks = for_neovim(&core, pane, &root, files, Goes::Never, &reviews.with).await;
            nvim.tell("nvim_exec_lua", nvim::lua("review", asks));
            known = Some(now);
        }
        // A commit never changes.
        if known.is_some() && matches!(reviews.with, ComparedWith::Commit(_)) {
            return;
        }
        // In a repository where Git needs long, an agent that writes all the time does not keep it busy.
        let pause = TOGETHER.max(began.elapsed() * 4);
        if is_away {
            // Nothing says when it is there again.
            let _ = timeout(AGAIN, wake.notified()).await;
        } else {
            wake.notified().await;
        }
        sleep(pause).await;
    }
}

/// What tells that a file in a worktree changed: the system, for each folder that Git does not ignore.
struct Eyes {
    wake: Arc<Notify>,
    /// Which folders the ones of the worktree and of its Git are. Others can come under the same names, and the system
    /// says nothing while a program, such as an agent, still works in the old ones.
    are: [Option<(u64, u64)>; 2],
    /// `None`: the system cannot. Then only the key brings new files.
    watcher: Option<RecommendedWatcher>,
    folders: Arc<Mutex<BTreeSet<PathBuf>>>,
    /// There is a folder that nobody watches yet.
    is_new: Arc<AtomicBool>,
}

impl Eyes {
    fn new(wake: Arc<Notify>) -> Eyes {
        let folders = Arc::new(Mutex::new(BTreeSet::<PathBuf>::new()));
        let is_new = Arc::new(AtomicBool::new(true));
        let (known, has_new) = (folders.clone(), is_new.clone());
        let wakes = wake.clone();
        let changed = move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else {
                return wakes.notify_one();
            };
            // The system told less than what happened.
            if event.need_rescan() {
                has_new.store(true, Ordering::Relaxed);
                return wakes.notify_one();
            }
            let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
            // Another one can come under the same name, also of the worktree itself.
            if let EventKind::Remove(_) = event.kind
                && event.paths.iter().any(|path| known.remove(path))
            {
                has_new.store(true, Ordering::Relaxed);
                return wakes.notify_one();
            }
            let mut own = event.paths.iter();
            // On a Mac, the ones that Git ignores are watched too.
            if !own.any(|path| path.parent().is_some_and(|folder| known.contains(folder))) {
                return;
            }
            if let EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_)) = event.kind {
                for folder in event.paths.iter().filter(|path| path.is_dir()) {
                    // One with this name can have been there before, and nobody watches the new one.
                    known.retain(|known| !known.starts_with(folder));
                    has_new.store(true, Ordering::Relaxed);
                }
            }
            wakes.notify_one();
        };
        // Not when somebody reads a file, as Git does when Kea asks it.
        let config = Config::default().with_event_kinds(EventKindMask::CORE);
        Eyes {
            wake,
            are: [None; 2],
            watcher: RecommendedWatcher::new(changed, config).ok(),
            folders,
            is_new,
        }
    }

    /// Watches the folders that are new since the last time.
    async fn look(mut self, root: PathBuf) -> Eyes {
        let wake = self.wake.clone();
        let look = move || {
            let which = |folder: PathBuf| {
                let about = fs::metadata(folder).ok()?;
                Some((about.dev(), about.ino()))
            };
            let git = changed::git_folder(&root);
            let are = [which(root.clone()), git.and_then(which)];
            if self.are != are {
                self = Eyes::new(self.wake.clone());
                self.are = are;
            }
            if self.is_new.swap(false, Ordering::Relaxed) {
                self.add_folders(&root);
            }
            self
        };
        let looked = spawn_blocking(look).await;
        looked.unwrap_or_else(|_| Eyes::new(wake))
    }

    fn add_folders(&mut self, root: &Path) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        // A Mac watches all below a folder at once.
        let has_all = |folder: &Path| cfg!(target_os = "macos") && folder.starts_with(root);
        // That of Git, for a commit and the end of a merge.
        for folder in changed::git_folder(root).into_iter().chain(folders(root)) {
            let mut known = self.folders.lock().unwrap_or_else(PoisonError::into_inner);
            if !known.insert(folder.clone()) {
                continue;
            }
            drop(known);
            let mode = match has_all(&folder) {
                true if folder != *root => continue,
                true => RecursiveMode::Recursive,
                false => RecursiveMode::NonRecursive,
            };
            // It can be gone already. When the system watches too much, the ones before still count.
            let _ = watcher.watch(&folder, mode);
        }
    }
}

/// The folders of a worktree that Git does not ignore, and not those of another repository in it.
fn folders(root: &Path) -> impl Iterator<Item = PathBuf> {
    let mut walk = WalkBuilder::new(root);
    walk.hidden(false).ignore(false);
    walk.filter_entry(|entry| {
        let is_folder = entry.file_type().is_some_and(|kind| kind.is_dir());
        let is_other = || entry.depth() > 0 && entry.path().join(".git").exists();
        is_folder && entry.file_name() != OsStr::new(".git") && !is_other()
    });
    walk.build().flatten().map(|entry| entry.into_path())
}
