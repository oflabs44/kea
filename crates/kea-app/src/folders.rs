//! What the panel shows to open a folder as a project: the folders below the one that is typed. The server of the
//! machine lists them (`pick.folders`), each time that the path gets another folder. The letters after the last `/`
//! are looked for here, so they work at once also over a slow line.

use std::cmp::Reverse;
use std::path::Path;

use kea_client::look::Setting;
use kea_client::{PickRow, Project, Text};
use rune::{El, GrowthSpec, ScrollSpec, Tx, col, el, icon, row, text};
use serde_json::{Map, Value};

use crate::draw::rgb;
use crate::files::FOLDER;
use crate::layout;
use crate::link::{Answer, Ended, clean};
use crate::machine::At;
use crate::new_project::NewProject;
use crate::panel::{Choice, FIELD, LINE_HEIGHT, MOST, PAD, one_of, score, step};
use crate::shortcuts::InList;
use crate::theme::Theme;
use crate::window::Window;

/// After so many seconds without an answer, the panel says so.
const SLOW: f64 = 0.5;

/// Where a path begins that says nothing else.
pub const HOME: &str = "~/";

/// What the chosen folder is for. With the box of a new project, it comes back after the panel.
pub enum PickedFor {
    /// To make a project of it.
    Open,
    Add(Box<NewProject>),
    Setting(&'static Setting),
}

pub struct Folders {
    pub machine: At,
    pub purpose: PickedFor,
    /// Its name, when the window has several.
    pub elsewhere: Option<String>,
    /// The folder that the server was asked for last, as it is in the field.
    asked: String,
    /// The last one that came. While another one is on its way, its rows stay.
    listed: Listed,
    /// What of it fits the letters, the best first.
    found: Vec<Row>,
    /// The chosen one of them.
    at: usize,
    far: Far,
}

/// How far the folder in the field is. Another folder makes each of them `Waits`, but not `Opens`.
enum Far {
    /// Its rows are here.
    Here,
    Waits(Wait),
    /// There are no rows. This is for the person.
    Failed(String),
    /// The server makes the project. It ends with the panel, or becomes `Failed`.
    Opens,
}

struct Wait {
    /// `None`: nobody could ask.
    answer: Option<Answer>,
    /// On the clock of the window.
    since: f64,
    /// For [`SLOW`].
    is_slow: bool,
    /// The person pressed Enter already.
    opens: bool,
}

#[derive(Default)]
struct Listed {
    /// As it is in the field, with a `/` at its end.
    typed: String,
    /// The whole path.
    folder: String,
    names: Vec<String>,
    is_cut: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Row {
    /// The folder itself.
    Own,
    Below(String),
}

/// The folder of a path in the field, and the letters after it.
fn split(typed: &str) -> (String, &str) {
    let (folder, letters) = match typed.rfind('/') {
        Some(at) => typed.split_at(at + 1),
        None if typed == "~" => (HOME, ""),
        None => ("", typed),
    };
    match folder.starts_with('/') || folder.starts_with(HOME) {
        true => (folder.to_owned(), letters),
        false => (format!("{HOME}{folder}"), letters),
    }
}

impl Folders {
    pub fn new(machine: At, elsewhere: Option<String>, purpose: PickedFor) -> Folders {
        Folders {
            machine,
            purpose,
            elsewhere,
            asked: String::new(),
            listed: Listed::default(),
            found: Vec::new(),
            at: 0,
            far: Far::Here,
        }
    }

    /// The person changed the text. Gives the folder that the server has to list for it.
    pub fn typed(&mut self, typed: &str) -> Option<String> {
        if self.opens() {
            return None;
        }
        let (folder, _) = split(typed);
        if folder == self.listed.typed {
            self.asked = folder;
            self.far = Far::Here;
            self.find(typed);
            return None;
        }
        if let Far::Waits(wait) = &mut self.far {
            // It was for the text before.
            wait.opens = false;
        }
        (folder != self.asked).then_some(folder)
    }

    /// The server was asked for this folder.
    pub fn asks(&mut self, folder: String, answer: Option<Answer>, now: f64) {
        self.asked = folder;
        self.far = Far::Waits(Wait {
            answer,
            since: now,
            is_slow: false,
            opens: false,
        });
    }

    /// Takes what came. Gives whether there is something new to draw, and the folder to open when the person pressed
    /// Enter before.
    pub fn take(&mut self, typed: &str, now: f64) -> (bool, Option<String>) {
        let Far::Waits(wait) = &mut self.far else {
            return (false, None);
        };
        let ended = match &mut wait.answer {
            Some(answer) => answer.take(),
            None => Some(Ended::Lost),
        };
        let opens = wait.opens;
        self.far = match ended {
            None => {
                let is_slow = now >= wait.since + SLOW;
                let was_slow = std::mem::replace(&mut wait.is_slow, is_slow);
                return (is_slow != was_slow, None);
            }
            Some(Ended::Did(result)) => {
                self.listed = listed(self.asked.clone(), result);
                self.find(typed);
                // Nobody has seen the rows yet, so only the very folder that was typed is meant.
                let is_meant = match self.found.first() {
                    Some(Row::Own) => true,
                    Some(Row::Below(name)) => name == split(typed).1,
                    None => false,
                };
                self.far = Far::Here;
                return (true, self.chosen().filter(|_| opens && is_meant));
            }
            Some(Ended::Refused(refused)) => Far::Failed(why(&refused, self.elsewhere.as_deref())),
            Some(Ended::Lost) => {
                // The next letter asks again.
                self.asked.clear();
                Far::Failed("Not connected. Type on when the connection is back.".to_owned())
            }
        };
        (true, None)
    }

    /// When the panel has to say that nothing comes.
    pub fn next_look(&self) -> Option<f64> {
        match &self.far {
            Far::Waits(wait) if !wait.is_slow => Some(wait.since + SLOW),
            _ => None,
        }
    }

    fn find(&mut self, typed: &str) {
        self.at = 0;
        let letters = split(typed).1;
        if letters.is_empty() {
            let names = self
                .listed
                .names
                .iter()
                .filter(|name| !name.starts_with('.'));
            let below = names.map(|name| Row::Below(name.clone()));
            self.found = std::iter::once(Row::Own).chain(below).collect();
            return;
        }
        let small: Vec<char> = letters.to_lowercase().chars().collect();
        let has_dot = letters.starts_with('.');
        let names = self.listed.names.iter();
        let mut scored: Vec<_> = names
            .filter(|name| name.starts_with('.') == has_dot)
            .filter_map(|name| {
                let lower: Vec<char> = name.to_lowercase().chars().collect();
                // Who types a path begins with its first letter.
                let is = (name == letters, lower == small, lower.starts_with(&small));
                Some((Reverse((is, score(&small, &lower)?)), name))
            })
            .collect();
        scored.sort_by_key(|(score, _)| *score);
        let names = scored.into_iter().map(|(_, name)| name);
        self.found = names.map(|name| Row::Below(name.clone())).collect();
    }

    /// Enter: the whole path of the folder to open. Before its rows are here, it waits for them.
    pub fn enter(&mut self) -> Option<String> {
        match &mut self.far {
            Far::Here => self.chosen(),
            Far::Waits(wait) => {
                wait.opens = true;
                None
            }
            // Only the project did not come, so it can be tried again.
            Far::Failed(_) if self.asked == self.listed.typed => self.chosen(),
            Far::Failed(_) | Far::Opens => None,
        }
    }

    fn chosen(&self) -> Option<String> {
        self.found.get(self.at).map(|row| self.listed.path(row))
    }

    /// What the field has then, to look into the chosen folder.
    pub fn into(&self) -> Option<String> {
        match (&self.far, self.found.get(self.at)?) {
            (Far::Here, Row::Below(name)) => Some(self.listed.inside(name)),
            _ => None,
        }
    }

    pub fn step(&mut self, by: isize) -> usize {
        self.at = step(self.at, by, self.found.len().saturating_sub(1));
        self.at
    }

    /// The server makes the project now, and what one types is for its pane.
    pub fn begins(&mut self) {
        self.far = Far::Opens;
    }

    pub fn opens(&self) -> bool {
        matches!(self.far, Far::Opens)
    }

    /// The project did not come. With the next letter, the rows are there again.
    pub fn failed(&mut self, why: String) {
        self.far = Far::Failed(why);
    }

    /// For the person, when there is more to say than the rows do.
    fn says(&self) -> Option<String> {
        match &self.far {
            Far::Failed(why) => Some(why.clone()),
            Far::Waits(wait) if wait.is_slow => {
                let folder = &self.asked;
                Some(match &self.elsewhere {
                    Some(machine) => format!("{folder} on {machine} does not answer yet."),
                    None => format!("{folder} does not answer yet."),
                })
            }
            Far::Here if self.listed.is_cut => Some(
                "There are more folders than show here. Type the name with a / after it."
                    .to_owned(),
            ),
            Far::Here if self.found.is_empty() => Some("No folder here has this name.".to_owned()),
            Far::Here | Far::Waits(_) | Far::Opens => None,
        }
    }

    /// All below the field, when there is something. `room`: from the top edge of the card on.
    pub fn view(&self, room: f32, theme: &Theme) -> Option<El> {
        let says = self.says();
        let has_rows = match &self.far {
            Far::Here | Far::Opens => true,
            // Those of the folder before, for a moment.
            Far::Waits(wait) => !wait.is_slow,
            Far::Failed(_) => false,
        };
        let count = if has_rows { self.found.len() } else { 0 };
        let note = if says.is_some() { LINE_HEIGHT } else { 0.0 };
        let all = count as f32 * LINE_HEIGHT;
        let most = (room - FIELD - note).max(LINE_HEIGHT);
        let height = all.min(MOST as f32 * LINE_HEIGHT).min(most);
        let rows = col()
            .w_full()
            .key("rows")
            .growth(GrowthSpec::default())
            .virtual_rows_key_with(
                count,
                LINE_HEIGHT,
                |_: &Window, at, key: &mut dyn FnMut(&str)| key(&format!("found-{at}")),
                |s: &Window, at| {
                    let line = s.folders().and_then(|folders| folders.line(at, s));
                    line.unwrap_or_else(|| el().w_full().h(LINE_HEIGHT))
                },
            )
            .virtual_rows_version(count);
        let found = col()
            .key("found")
            .role("listbox")
            .label("Folders")
            .w_full()
            .h(height)
            .scroll(ScrollSpec::default())
            .child(rows);
        let says = says.map(|says| {
            let says = text(says).font(theme.font).color(rgb(theme.quiet));
            row()
                .w_full()
                .h(LINE_HEIGHT)
                .px(PAD)
                .items_center()
                .child(says.min_w(0.0).truncate())
        });
        let all = col().w_full().children((count > 0).then_some(found));
        (count > 0 || says.is_some()).then(|| all.children(says))
    }

    fn line(&self, at: usize, s: &Window) -> Option<El> {
        let theme = s.theme();
        let row = self.found.get(at)?;
        let is_chosen = at == self.at;
        let path = self.listed.path(row);
        let project = s.projects(self.machine).iter().find(|p| has(p, &path));
        let (own, takes) = match self.purpose {
            PickedFor::Open => ("Open this folder", "opens"),
            PickedFor::Add(_) | PickedFor::Setting(_) => ("Take this folder", "takes"),
        };
        let (name, does) = match row {
            Row::Own => (own, Choice::Project(self.machine, path.clone())),
            Row::Below(name) => (&name[..], Choice::Into(self.listed.inside(name))),
        };
        let beside = match (project, row) {
            (Some(project), _) => format!("Project {}", project.name),
            (None, Row::Own) => {
                let name = Path::new(&path).file_name();
                name.map_or(path.clone(), |name| name.to_string_lossy().into_owned())
            }
            (None, Row::Below(_)) if is_chosen => match s.shortcuts.now.list_key(InList::Into) {
                Some(key) => format!("Enter {takes} it, {key} looks into it"),
                None => format!("Enter {takes} it"),
            },
            (None, Row::Below(_)) => String::new(),
        };
        let line = self::row()
            .key(format!("found-{at}"))
            .role("option")
            .label(format!("{name}, {beside}"))
            .on_press(move |s: &mut Window, tx: &mut Tx| s.pick(does.clone(), tx));
        let name = text(name.to_owned()).font(theme.font).color(rgb(theme.ink));
        let beside = text(beside).font(theme.font).color(rgb(theme.quiet));
        let line = one_of(line, is_chosen, theme)
            .child(
                el().size(20.0, 20.0)
                    .center()
                    .child(icon(&FOLDER, layout::icon::FULL)),
            )
            .child(name.grow(1.0).min_w(0.0).truncate())
            .child(beside.truncate());
        Some(line)
    }
}

impl Listed {
    /// The whole path of this row.
    fn path(&self, row: &Row) -> String {
        match row {
            Row::Own => self.folder.clone(),
            Row::Below(name) => match self.folder.ends_with('/') {
                true => format!("{}{name}", self.folder),
                false => format!("{}/{name}", self.folder),
            },
        }
    }

    fn inside(&self, name: &str) -> String {
        format!("{}{name}/", self.typed)
    }
}

fn has(project: &Project, folder: &str) -> bool {
    let mut folders = project.folders.iter();
    folders.any(|one| matches!(one, Text::Utf8(one) if Path::new(one) == Path::new(folder)))
}

/// `typed`: the folder, as it is in the field.
fn listed(typed: String, mut result: Map<String, Value>) -> Listed {
    let mut take = |name: &str| result.remove(name).unwrap_or_default();
    let folder = take("folder").as_str().unwrap_or_default().to_owned();
    let rows: Vec<PickRow> = serde_json::from_value(take("rows")).unwrap_or_default();
    // Nobody can type a name with other characters than the ones that show.
    let is_right = |row: &PickRow| matches!(&row.file, Some(Text::Utf8(file)) if Path::new(file).file_name() == Some(row.text.as_ref()));
    let rows = rows.into_iter().filter(is_right);
    Listed {
        typed,
        folder,
        names: rows.map(|row| row.text).collect(),
        is_cut: take("cut").as_bool().unwrap_or(false),
    }
}

/// What the server refused, for the person. `machine`: its name, when the window has several.
pub fn why(refused: &kea_client::Refused, machine: Option<&str>) -> String {
    match refused.reason {
        kea_client::Reason::UnknownCommand => {
            let machine = machine.unwrap_or("this machine");
            format!("The Kea on {machine} needs an update for this.")
        }
        _ => format!("{}.", clean(&refused.why)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::HERE;
    use tokio::sync::oneshot;

    fn folders(names: &[&str]) -> Folders {
        let mut folders = Folders::new(HERE, None, PickedFor::Open);
        folders.asks(HOME.to_owned(), None, 0.0);
        folders.listed = Listed {
            typed: HOME.to_owned(),
            folder: "/me".to_owned(),
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            is_cut: false,
        };
        folders
    }

    #[test]
    fn the_folder_that_one_means_is_first() {
        let mut folders = folders(&[".config", "a-kea", "code", "Kea", "kea-v1"]);
        for (typed, expected) in [
            ("~/", &["", "a-kea", "code", "Kea", "kea-v1"][..]),
            ("~", &["", "a-kea", "code", "Kea", "kea-v1"]),
            ("~/kea", &["Kea", "kea-v1", "a-kea"]),
            // Without a start, a path is from the home folder.
            ("kv", &["kea-v1"]),
            ("~/.", &[".config"]),
            ("~/con", &[]),
        ] {
            assert_eq!(folders.typed(typed), None, "{typed}");
            let names = folders.found.iter().map(|row| match row {
                Row::Own => "",
                Row::Below(name) => name,
            });
            assert_eq!(names.collect::<Vec<_>>(), expected, "{typed}");
        }
        assert_eq!(folders.typed("/srv/x"), Some("/srv/".to_owned()));
        assert_eq!(folders.typed("code/x"), Some("~/code/".to_owned()));
        assert_eq!(folders.typed("~code/x"), Some("~/~code/".to_owned()));
    }

    /// It can be among those that did not come.
    #[test]
    fn a_name_that_is_not_in_a_cut_list_is_not_said_to_be_missing() {
        let mut folders = folders(&["code"]);
        folders.listed.is_cut = true;
        folders.typed("~/shop");
        assert!(folders.says().unwrap().starts_with("There are more"));
    }

    #[test]
    fn it_says_that_a_folder_does_not_answer_and_goes_on_elsewhere() {
        let mut folders = folders(&["code"]);
        let (_waits, answer) = oneshot::channel();
        assert_eq!(folders.typed("/dead/"), Some("/dead/".to_owned()));
        folders.asks("/dead/".to_owned(), Some(Answer(answer)), 1.0);
        assert_eq!(folders.take("/dead/", 1.1), (false, None));
        assert_eq!(folders.says(), None);
        assert_eq!(folders.next_look(), Some(1.0 + SLOW));
        assert_eq!(folders.take("/dead/", 1.0 + SLOW), (true, None));
        assert!(folders.says().unwrap().starts_with("/dead/ does not"));
        assert_eq!(folders.typed("~/"), None);
        assert_eq!(folders.says(), None);
        assert_eq!(folders.enter(), Some("/me".to_owned()));
    }
}
