//! Rows for the picker that are in no list of files: Neovim and its language servers have them, or Git.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use kea_nvim::Value;
use kea_protocol::client::PickRow;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Comment, CommentState, Content, Diagnostic, PaneId, ProjectId, Severity, WorkerId,
};
use kea_protocol::text::{Environment, Text};

use super::{Listing, changed, harmless};
use crate::commands;
use crate::core::Core;
use crate::editor::{file, makes_no_sense, on_path, text};
use crate::hears::{HeardFolders, Hears};
use crate::model::{Model, PaneRef, ProjectRef, Refusal, refuse};
use crate::servers::{self, Of};

/// The most rows that somebody is asked for.
const MOST: u64 = 20_000;
/// In characters. What is longer is cut.
const LONGEST: usize = 1000;

/// Who has the rows.
pub struct Given {
    core: Arc<Core>,
    /// The folders of the project, and for a list also that of its editor: a name begins after them.
    folders: Vec<Text>,
    /// Of the project: its editors are asked.
    worker: Option<WorkerId>,
    what: What,
    /// Of the client that gets the rows.
    pub hears: Hears,
}

pub enum What {
    Diagnostics,
    /// By a few letters of their names.
    Symbols,
    /// Of this file, in its order.
    Outline(Text),
    /// By Git: where this pane works, or else in the folders of the project.
    Changed(Option<PaneId>),
    Comments(ProjectId),
    /// The quickfix or location list of the editor in a pane.
    List(PaneId),
}

impl What {
    /// `project`: its place.
    pub fn outline(model: &Model, project: usize) -> Result<What, Refusal> {
        Ok(What::Outline(model.seen_in(project)?.file))
    }
}

/// What came.
#[derive(Default)]
pub struct Loaded {
    pub rows: Vec<PickRow>,
    /// For the person: what is not known.
    pub says: Option<String>,
}

impl Given {
    pub fn new(core: Arc<Core>, what: What, project: ProjectId) -> Result<Given, Refusal> {
        let (folders, worker) = core.look(|model| {
            let project = &model.projects[model.position(&ProjectRef::Id(project))?];
            let mut folders = project.folders.clone();
            if let What::List(pane) = what
                && let Content::Editor(editor) = &model.look(pane)?.0.content
            {
                folders.extend(editor.root.clone());
            }
            Ok::<_, Refusal>((folders, project.worker.clone()))
        })?;
        Ok(Given {
            core,
            folders,
            worker,
            what,
            hears: Hears::caller(),
        })
    }

    /// With the file at its end, for who looks for the errors of one file. Not for a symbol: its own name counts.
    pub fn matched(&self, row: &PickRow) -> String {
        match &row.detail {
            Some(file) if !matches!(self.what, What::Symbols | What::Outline(_)) => {
                format!("{} {file}", row.text)
            }
            _ => row.text.clone(),
        }
    }

    /// Whether another text needs other rows.
    pub fn asks_each(&self) -> bool {
        matches!(self.what, What::Symbols)
    }

    /// Asks for the rows, and gives them once or more. The last ones are not [`Listing::Runs`].
    pub async fn rows(self: Arc<Self>, text: String, gives: impl Fn(Loaded, Listing) + Send) {
        let folders = self.core.look(HeardFolders::for_caller);
        let gives = |mut loaded: Loaded, listing| {
            let is_hidden = |file: &Text| folders.hide(&super::path(file));
            (loaded.rows).retain(|row| !row.file.as_ref().is_some_and(is_hidden));
            gives(loaded, listing);
        };
        let rows = match &self.what {
            What::Diagnostics => match self.diagnostics(true).await {
                // The servers can still say more.
                Ok((loaded, Listing::Runs)) => {
                    gives(loaded, Listing::Runs);
                    self.diagnostics(false).await
                }
                known => known,
            },
            // Many servers would give all that they have.
            What::Symbols if text.trim().is_empty() => Ok((Loaded::default(), Listing::Done)),
            What::Symbols => self.symbols(Of::Project(text)).await,
            What::Outline(file) => self.symbols(Of::File(file.clone())).await,
            What::Changed(pane) => self.changed(*pane).await,
            What::Comments(project) => Ok(self.comments(*project)),
            What::List(pane) => self.list(*pane).await,
        };
        match rows {
            Ok((loaded, listing)) => gives(loaded, listing),
            Err(refusal) => {
                let mut says = format!("{}.", refusal.why);
                if let Some(first) = says.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                let loaded = Loaded {
                    says: Some(says),
                    ..Loaded::default()
                };
                gives(loaded, Listing::Done);
            }
        }
    }

    /// The name of a file from its folder on, to show.
    fn name(&self, file: &Text) -> String {
        name_in(&self.folders, file)
    }

    async fn diagnostics(&self, is_now: bool) -> Result<(Loaded, Listing), Refusal> {
        let (known, says) = servers::known(&self.core, self.worker.clone(), is_now).await?;
        let listing = match known.cut {
            _ if is_now && says.is_some() && !known.files.is_empty() => Listing::Runs,
            true => Listing::Cut,
            false => Listing::Done,
        };
        let row = |one: Diagnostic| PickRow {
            text: one_line(&one.text),
            detail: Some(self.name(&one.file)),
            file: Some(one.file),
            line: Some(one.start.line),
            column: Some(one.start.column),
            kind: Some(severity(one.severity).to_owned()),
            ..PickRow::default()
        };
        let rows = known.list.into_iter().map(row).collect();
        Ok((Loaded { rows, says }, listing))
    }

    async fn symbols(&self, of: Of) -> Result<(Loaded, Listing), Refusal> {
        let is_outline = matches!(of, Of::File(_));
        let (found, says) = servers::symbols_for(&self.core, self.worker.clone(), of).await?;
        let listing = match found.cut {
            true => Listing::Cut,
            false => Listing::Done,
        };
        let rows = found.list.into_iter().filter_map(|place| {
            let symbol = place.symbol?;
            Some(PickRow {
                text: one_line(&symbol.name),
                detail: Some(self.name(&place.file)),
                file: Some(place.file),
                line: Some(place.start.line),
                column: Some(place.start.column),
                kind: symbol.kind,
                within: symbol.within.map(|within| one_line(&within)),
                ..PickRow::default()
            })
        });
        let mut rows: Vec<_> = rows.collect();
        // Some servers sort them by their names.
        if is_outline {
            rows.sort_by_key(|row| (row.line, row.column));
            // Some servers name the module there, which is in no row.
            let names: HashSet<_> = rows.iter().map(|row| row.text.clone()).collect();
            for row in &mut rows {
                row.within = row.within.take().filter(|within| names.contains(within));
            }
        }
        Ok((Loaded { rows, says }, listing))
    }

    async fn changed(&self, pane: Option<PaneId>) -> Result<(Loaded, Listing), Refusal> {
        let look = |env: &Environment| on_path(env, "git").map(|git| (git, env.clone()));
        let found = self.core.login.find("git", look).await;
        let ((git, env), _) = found.or_else(|why| refuse(Reason::Command, why))?;
        let mut names = self.folders.clone();
        // Such as the worktree of a helper. In a repository of the project, all of its folders count.
        if let Some(pane) = pane
            && let Some(root) = changed::root_apart(&self.core, pane, names.clone()).await?
        {
            names = vec![root.into_os_string().into()];
        }
        let folders: Vec<_> = names.iter().map(super::path).collect();
        let mut found = changed::of(&git, &env, &folders).await?;
        // Here, because the row of a deleted one has no file.
        let heard_of = self.core.look(HeardFolders::for_caller);
        found.retain(|file, _| !heard_of.hide(file));
        let row = |(file, kind): (PathBuf, &'static str)| {
            let file = Text::from(file.into_os_string());
            PickRow {
                text: name_in(&names, &file),
                // One that is gone cannot open.
                file: (kind != "deleted").then_some(file),
                kind: Some(kind.to_owned()),
                ..PickRow::default()
            }
        };
        let rows = found.into_iter().map(row).collect();
        Ok((Loaded { rows, says: None }, Listing::Done))
    }

    fn comments(&self, project: ProjectId) -> (Loaded, Listing) {
        let row = |one: Comment| PickRow {
            text: one_line(&one.text),
            detail: Some(match one.state {
                CommentState::LinesGone => {
                    format!("{}, its lines are deleted", self.name(&one.file))
                }
                _ => self.name(&one.file),
            }),
            file: Some(one.file),
            line: Some(one.first),
            ..PickRow::default()
        };
        let all = self.core.look(|model| model.comments(project));
        let rows = all.into_iter().map(row).collect();
        (Loaded { rows, says: None }, Listing::Done)
    }

    async fn list(&self, pane: PaneId) -> Result<(Loaded, Listing), Refusal> {
        let (_, editor) = commands::the_editor_of(&self.core, &PaneRef::Id(pane)).await?;
        let said = editor
            .asks_only("list", vec![pane.0.into(), MOST.into()])
            .await?;
        let read = || {
            let [rows, total, at] = said.as_array()?.as_slice() else {
                return None;
            };
            let at = at.as_u64()?;
            let rows = rows.as_array()?.iter().zip(1..);
            let rows = rows.map(|(row, number)| self.of_list(row, number, at));
            Some((rows.collect::<Option<Vec<_>>>()?, total.as_u64()?))
        };
        let Some((rows, total)) = read() else {
            return makes_no_sense();
        };
        let listing = match total > rows.len() as u64 {
            true => Listing::Cut,
            false => Listing::Done,
        };
        Ok((Loaded { rows, says: None }, listing))
    }

    fn of_list(&self, row: &Value, number: u64, at: u64) -> Option<PickRow> {
        let [name, line, column, says, kind] = row.as_array()?.as_slice() else {
            return None;
        };
        // Such as a line that a compiler printed between two errors.
        let name = file(name).filter(|name| *name != Text::Utf8(String::new()));
        // Some lists name only files.
        let line = line.as_u64().filter(|_| name.is_some());
        let line = line.map(|line| line.max(1));
        let kind = match kind.as_str().unwrap_or_default() {
            "e" | "E" => Some(Severity::Error),
            "w" | "W" => Some(Severity::Warning),
            "i" | "I" => Some(Severity::Info),
            "n" | "N" => Some(Severity::Hint),
            _ => None,
        };
        Some(PickRow {
            text: one_line(&text(says).unwrap_or_default()),
            detail: name.as_ref().map(|name| self.name(name)),
            file: name,
            line,
            column: line.and(column.as_u64()),
            kind: kind.map(|kind| severity(kind).to_owned()),
            row: Some(number),
            recommended: number == at,
            ..PickRow::default()
        })
    }
}

fn name_in(folders: &[Text], file: &Text) -> String {
    let file = super::path(file);
    let folders = folders.iter().map(super::path);
    let below = folders.filter_map(|folder| file.strip_prefix(folder).ok());
    let name = below
        .min_by_key(|name| name.as_os_str().len())
        .unwrap_or(&file);
    harmless(&name.to_string_lossy())
}

fn severity(of: Severity) -> &'static str {
    match of {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
        Severity::Hint => "hint",
    }
}

/// A text on one line, safe to draw.
fn one_line(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    let line: String = words.join(" ").chars().take(LONGEST).collect();
    harmless(&line)
}
