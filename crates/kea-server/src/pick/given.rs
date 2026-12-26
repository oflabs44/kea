//! Rows for the picker that are in no list of files: Neovim has them.

use std::sync::Arc;

use kea_nvim::Value;
use kea_protocol::client::PickRow;
use kea_protocol::state::PaneId;
use kea_protocol::text::Text;

use super::{Listing, harmless};
use crate::commands;
use crate::core::Core;
use crate::editor::{file, makes_no_sense, text};
use crate::model::{PaneRef, Refusal};

/// The most rows that somebody is asked for.
const MOST: u64 = 20_000;
/// In characters. What is longer is cut.
const LONGEST: usize = 300;

/// Who has the rows.
pub struct Given {
    pub core: Arc<Core>,
    /// The folders of the project: a name begins after them.
    pub folders: Vec<Text>,
    pub what: What,
}

pub enum What {
    /// The quickfix or location list of the editor in a pane.
    List(PaneId),
}

/// What came.
#[derive(Default)]
pub struct Loaded {
    pub rows: Vec<PickRow>,
    /// For the person: what is not known.
    pub says: Option<String>,
}

impl Given {
    /// Whether another text needs other rows.
    pub fn asks_each(&self) -> bool {
        match self.what {
            What::List(_) => false,
        }
    }

    /// Asks for the rows, and gives them once or more. The last ones are not [`Listing::Runs`].
    pub async fn rows(self: Arc<Self>, _text: String, gives: impl Fn(Loaded, Listing) + Send) {
        let rows = match self.what {
            What::List(pane) => self.list(pane).await,
        };
        match rows {
            Ok((loaded, listing)) => gives(loaded, listing),
            Err(refusal) => {
                let mut why = refusal.why.chars();
                let first = why.next().map(|first| first.to_ascii_uppercase());
                let says = first.into_iter().chain(why).chain(['.']).collect();
                let rows = Vec::new();
                gives(
                    Loaded {
                        rows,
                        says: Some(says),
                    },
                    Listing::Done,
                );
            }
        }
    }

    /// The name of a file from its folder on, to show.
    fn name(&self, file: &Text) -> String {
        let file = super::path(file);
        let folders = self.folders.iter().map(super::path);
        let below = folders.filter_map(|folder| file.strip_prefix(folder).ok());
        let name = below
            .min_by_key(|name| name.as_os_str().len())
            .unwrap_or(&file);
        harmless(&name.to_string_lossy())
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
        let line = line.as_u64().filter(|line| *line > 0 && name.is_some());
        Some(PickRow {
            text: one_line(&text(says).unwrap_or_default()),
            detail: name.as_ref().map(|name| self.name(name)),
            file: name,
            line,
            column: line.and(column.as_u64()),
            kind: match kind
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "e" => Some("error".to_owned()),
                "w" => Some("warning".to_owned()),
                "i" => Some("info".to_owned()),
                "n" => Some("hint".to_owned()),
                _ => None,
            },
            row: Some(number),
            recommended: number == at,
            ..PickRow::default()
        })
    }
}

/// A text on one line, safe to draw.
fn one_line(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    let line: String = words.join(" ").chars().take(LONGEST).collect();
    harmless(&line)
}
