//! What the panel shows of a server: the files of a project, or the lines in them that have a text. The server searches
//! ([decision 11](../../../docs/decisions/11-the-picker.md)), and this keeps the rows that one sees and says when nothing
//! comes. The field is Kea's own, so a letter shows at once, also over a slow line.

mod colours;
mod view;

use std::pin::Pin;

use kea_client::{
    Colours, Connection, Error, PickRow, PickSource, PickState, Picked, ProjectId, Reason, Text,
};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};

use crate::link::{Line, Wake, clean};
use crate::machine::On;
use crate::panel::{Edit, step};

pub use view::{Place, has_preview};

/// So many rows come at once: some above those that one sees, and more below.
const ROWS: u64 = 200;
const ABOVE: usize = 60;

/// After so many seconds without an answer, the panel says so.
const SLOW: f64 = 2.0;

/// Rows of the same text that changed a moment ago: who presses Enter so soon means the row that was there before.
const UNSEEN: f64 = 0.15;

/// What the window wants now. The last one counts.
#[derive(Clone, PartialEq, Default)]
struct Wants {
    text: String,
    /// The first row.
    first: u64,
    /// `None`: the window has no room for one, or no row is chosen.
    preview: Option<At>,
}

/// A place in a file, for a preview.
#[derive(Clone, PartialEq)]
struct At {
    file: Text,
    line: Option<u64>,
}

impl At {
    fn args(&self) -> Map<String, Value> {
        let mut args = Map::from_iter([("file".to_owned(), json!(self.file))]);
        args.extend(self.line.map(|line| ("line".to_owned(), json!(line))));
        args
    }
}

/// What a preview shows.
#[derive(Debug, Clone, PartialEq)]
enum Preview {
    Lines {
        /// The number of the first one.
        first: u64,
        rows: Vec<String>,
    },
    /// There is nothing to read, and this is why.
    Nothing(&'static str),
}

/// What the thread of the connection says.
enum Told {
    /// For this text.
    Rows(String, Picked),
    Preview(At, Preview),
    Colours(At, Colours),
    /// The server does not search.
    Failed(String),
    /// The connection ended. When it is back, so are the rows.
    Lost,
}

/// How far the answer to the last text is. A new text makes each of them `Waits`, and so does a new connection.
#[derive(Debug, Clone, PartialEq)]
enum Far {
    /// Nothing came for it. The rows are still those of the text before.
    Waits,
    Runs,
    /// These are all.
    Done,
    /// There can be more than these.
    Cut,
    /// For the person. Another text does not help.
    Failed(String),
    Lost,
}

/// What nothing came from for [`SLOW`].
#[derive(Debug, Clone, Copy, PartialEq)]
enum Slow {
    No,
    /// The server is there, so only its disk can keep it.
    Disk,
    Line,
}

/// The half of the window.
pub struct Search {
    pub source: PickSource,
    pub project: On<ProjectId>,
    /// What the field asks for when it is empty.
    pub asks: String,
    /// The machine, when the window has several.
    elsewhere: Option<String>,
    wants: watch::Sender<Wants>,
    told: mpsc::UnboundedReceiver<Told>,
    far: Far,
    /// When the last text was typed, or something came for it, on the clock of the window.
    since: f64,
    slow: Slow,
    /// The rows that are here, from `first` on, of `total`, for the text `of`.
    rows: Vec<PickRow>,
    first: usize,
    total: usize,
    of: Option<String>,
    missing: Vec<Text>,
    /// The chosen row, among all.
    at: usize,
    /// It, and its place, because the wheel can leave it far behind the rows that are here.
    kept: Option<(usize, PickRow)>,
    /// The row that was chosen before others came for the same text, and when that was.
    before: Option<(PickRow, f64)>,
    preview: Option<(At, Preview)>,
    /// They come by themselves, before the lines or after them, or never.
    colours: Option<(At, Colours)>,
}

/// The half of the connection.
pub struct Reader {
    source: PickSource,
    project: ProjectId,
    wants: watch::Receiver<Wants>,
    told: mpsc::UnboundedSender<Told>,
}

impl Search {
    /// `text`: what is in the field at the start.
    pub fn new(
        source: PickSource,
        project: On<ProjectId>,
        (name, elsewhere): (&str, Option<String>),
        text: String,
        now: f64,
    ) -> (Search, Reader) {
        let (wants, wanted) = watch::channel(Wants {
            text,
            ..Wants::default()
        });
        let (tell, told) = mpsc::unbounded_channel();
        let place = match &elsewhere {
            Some(machine) => format!("{name} on {machine}"),
            None => name.to_owned(),
        };
        let asks = match source {
            PickSource::Text => format!("Find text in the files of {place}"),
            PickSource::Files | PickSource::Unknown => format!("Find a file in {place}"),
        };
        let search = Search {
            source,
            project,
            asks,
            elsewhere,
            wants,
            told,
            far: Far::Waits,
            since: now,
            slow: Slow::No,
            rows: Vec::new(),
            first: 0,
            total: 0,
            of: None,
            missing: Vec::new(),
            at: 0,
            kept: None,
            before: None,
            preview: None,
            colours: None,
        };
        let reader = Reader {
            source,
            project: project.id,
            wants: wanted,
            told: tell,
        };
        (search, reader)
    }

    /// The person changed the text. The old rows stay until new ones come.
    pub fn typed(&mut self, text: &str, now: f64) {
        if self.wants.borrow().text == text {
            return;
        }
        self.wants.send_modify(|wants| {
            wants.text = text.to_owned();
            wants.first = 0;
        });
        if !matches!(self.far, Far::Failed(_) | Far::Lost) {
            self.far = Far::Waits;
        }
        // What does not answer goes on to be named.
        if self.slow == Slow::No {
            self.since = now;
        }
    }

    /// Takes what came. `is_silent`: the connection does not answer. The first one says whether there is something new to draw, and the second whether the list goes
    /// back to its start.
    pub fn take(&mut self, now: f64, is_silent: bool, has_preview: bool) -> (bool, bool) {
        let (mut is_new, mut is_other) = (false, false);
        while let Ok(told) = self.told.try_recv() {
            is_new = true;
            match told {
                Told::Rows(text, picked) => is_other |= self.has(text, picked, now),
                Told::Preview(at, preview) => self.preview = Some((at, preview)),
                Told::Colours(at, colours) => self.colours = Some((at, colours)),
                Told::Failed(why) => self.far = Far::Failed(why),
                Told::Lost => {
                    self.far = Far::Lost;
                    self.since = now;
                }
            }
        }
        self.keep();
        self.wants_preview(has_preview);
        let waits = matches!(self.far, Far::Waits | Far::Runs);
        let slow = match waits && now >= self.since + SLOW {
            false => Slow::No,
            true if is_silent => Slow::Line,
            true => Slow::Disk,
        };
        let was_slow = std::mem::replace(&mut self.slow, slow);
        (is_new || was_slow != self.slow, is_other)
    }

    /// The project is gone, and its files are of no use here. False: it says something already.
    pub fn is_over(&mut self) -> bool {
        if matches!(self.far, Far::Failed(_)) {
            return false;
        }
        self.far = Far::Failed("This project is not there any more.".to_owned());
        (self.rows, self.first, self.total) = (Vec::new(), 0, 0);
        self.kept = None;
        self.preview = None;
        true
    }

    /// Gives whether they are for another text than those before.
    fn has(&mut self, text: String, picked: Picked, now: f64) -> bool {
        if self.wants.borrow().text != text {
            return false;
        }
        self.far = match picked.state {
            PickState::Runs => Far::Runs,
            PickState::Done => Far::Done,
            PickState::Cut => Far::Cut,
            PickState::Failed => {
                Far::Failed("The search broke. Close this, and open it again.".to_owned())
            }
        };
        self.missing = picked.missing;
        self.since = now;
        let is_other = self.of.as_ref() != Some(&text);
        // It has only begun, and an empty list between two full ones would blink.
        if is_other && self.far == Far::Runs && picked.rows.is_empty() {
            return false;
        }
        let chosen = self.picked().cloned();
        self.total = usize::try_from(picked.total).unwrap_or(usize::MAX);
        self.first = self.wants.borrow().first as usize;
        self.rows = picked.rows;
        self.of = Some(text);
        if is_other {
            (self.at, self.kept, self.before) = (0, None, None);
            return true;
        }
        if let Some(chosen) = chosen {
            let is_it = |row: &PickRow| row.file == chosen.file && row.line == chosen.line;
            // Who went down to a row keeps it. Else the best one is chosen, whichever it is.
            if self.at > 0
                && let Some(at) = self.rows.iter().position(is_it)
            {
                self.at = self.first + at;
            }
            if !self.row(self.at).is_some_and(is_it) {
                self.before = Some((chosen, now));
            }
        }
        self.at = self.at.min(self.total.saturating_sub(1));
        false
    }

    /// `None`: it is not here yet.
    fn row(&self, at: usize) -> Option<&PickRow> {
        self.rows.get(at.checked_sub(self.first)?)
    }

    fn keep(&mut self) {
        if let Some(row) = self.row(self.at) {
            self.kept = Some((self.at, row.clone()));
        }
    }

    /// The chosen row. `None`: one went to it, and it is not here yet.
    fn picked(&self) -> Option<&PickRow> {
        let kept = self.kept.as_ref().filter(|(at, _)| *at == self.at);
        self.row(self.at).or(kept.map(|(_, row)| row))
    }

    /// What Enter opens: the row that the person saw.
    pub fn chosen(&self, now: f64) -> Option<&PickRow> {
        match &self.before {
            Some((row, changed)) if now < changed + UNSEEN => Some(row),
            _ => self.picked(),
        }
    }

    /// `is_split`: in a pane of its own.
    pub fn edit(&self, row: &PickRow, is_split: bool) -> Edit {
        Edit {
            machine: self.project.machine,
            file: row.file.clone(),
            line: row.line,
            column: row.column,
            is_split,
        }
    }

    /// Goes some rows on. After the last one comes the first, but not for a whole page.
    pub fn step(&mut self, by: isize) -> usize {
        self.at = step(self.at, by, self.total.saturating_sub(1));
        self.before = None;
        self.at
    }

    /// These rows show now, so the ones around them must be here. While a new text waits for its rows, the old ones stay.
    fn shows(&self, rows: std::ops::Range<usize>) {
        let end = rows.end.min(self.total);
        let is_here = rows.start >= self.first && end <= self.first + self.rows.len();
        if is_here || self.of.as_ref() != Some(&self.wants.borrow().text) {
            return;
        }
        let first = rows.start.saturating_sub(ABOVE) as u64;
        self.wants.send_if_modified(|wants| {
            let is_new = wants.first != first;
            wants.first = first;
            is_new
        });
    }

    fn wants_preview(&self, has_preview: bool) {
        let row = self.picked().filter(|_| has_preview);
        let at = row.map(|row| At {
            file: row.file.clone(),
            line: row.line,
        });
        self.wants.send_if_modified(|wants| {
            let is_new = wants.preview != at;
            wants.preview = at;
            is_new
        });
    }

    /// When the panel has to say that nothing comes.
    pub fn next_look(&self) -> Option<f64> {
        let waits = matches!(self.far, Far::Waits | Far::Runs) && self.slow == Slow::No;
        waits.then_some(self.since + SLOW)
    }
}

/// Why the rows of a connection ended.
enum Stop {
    /// The window has closed the panel.
    Closed,
    /// With the connection.
    Lost,
    /// The server refused, and does it again until something is different.
    Refused(String),
}

/// Answers the panel until it closes. When the connection comes back, so do the rows.
pub async fn keep(mut reader: Reader, mut line: watch::Receiver<Line>, wake: Wake) {
    loop {
        let now = line.borrow_and_update().clone();
        let told = match now {
            Line::Up(connection) => match reader.show(&connection, &wake).await {
                Stop::Closed => return,
                Stop::Lost => Told::Lost,
                Stop::Refused(why) => Told::Failed(why),
            },
            Line::Down(_) | Line::Over(_) => Told::Lost,
        };
        let _ = reader.told.send(told);
        wake();
        loop {
            tokio::select! {
                changed = line.changed() => match changed {
                    Ok(()) => break,
                    Err(_) => return,
                },
                changed = reader.wants.changed() => if changed.is_err() {
                    return;
                },
            }
        }
    }
}

type Reads<T> = Pin<Box<dyn Future<Output = Option<(At, T)>> + Send>>;

impl Reader {
    async fn show(&mut self, connection: &Connection, wake: &Wake) -> Stop {
        let mut pick = match connection.pick(self.source, self.project).await {
            Ok(pick) => pick,
            Err(Error::Refused(refused)) => {
                return Stop::Refused(match refused.reason {
                    Reason::UnknownMessage => "The Kea there needs an update for this.".to_owned(),
                    Reason::Folder => "This project has no folder to look in.".to_owned(),
                    _ => clean(&refused.why),
                });
            }
            Err(_) => return Stop::Lost,
        };
        let mut asked = None;
        // One at a time: who holds an arrow key down wants the last one, and not each on the way.
        let mut reads: Option<Reads<Preview>> = None;
        // Nothing waits for them: those of the next row take their place.
        let mut paints: Option<Reads<Colours>> = None;
        let mut has = None;
        loop {
            let wants = self.wants.borrow_and_update().clone();
            let asks = Some((wants.text, wants.first));
            if asked != asks {
                asked = asks;
                if let Some((text, first)) = asked.clone() {
                    pick.ask(text, first, ROWS);
                }
            }
            if reads.is_none() && has != wants.preview {
                has.clone_from(&wants.preview);
                let at = wants.preview;
                reads =
                    (at.clone()).map(|at| -> Reads<_> { Box::pin(read(connection.clone(), at)) });
                paints = at.map(|at| -> Reads<_> { Box::pin(paint(connection.clone(), at)) });
            }
            tokio::select! {
                changed = self.wants.changed() => if changed.is_err() {
                    return Stop::Closed;
                },
                rows = pick.next() => match rows {
                    Ok(rows) => {
                        let text = asked.as_ref().map(|(text, _)| text.clone());
                        let _ = self.told.send(Told::Rows(text.unwrap_or_default(), rows));
                        wake();
                    }
                    Err(_) => return Stop::Lost,
                },
                read = async { reads.as_mut().expect("the branch is off").await }, if reads.is_some() => {
                    reads = None;
                    if let Some((at, preview)) = read {
                        let _ = self.told.send(Told::Preview(at, preview));
                        wake();
                    }
                }
                paint = async { paints.as_mut().expect("the branch is off").await }, if paints.is_some() => {
                    paints = None;
                    if let Some((at, colours)) = paint {
                        let _ = self.told.send(Told::Colours(at, colours));
                        wake();
                    }
                }
            }
        }
    }
}

/// `None`: the connection ended.
async fn read(connection: Connection, at: At) -> Option<(At, Preview)> {
    let preview = match connection.call("pick.preview".to_owned(), at.args()).await {
        Ok(called) => lines(&called.result),
        Err(Error::Refused(refused)) if refused.reason == Reason::NoAnswer => {
            Preview::Nothing("The disk does not answer.")
        }
        Err(Error::Refused(_)) => Preview::Nothing("Nobody can read this file now."),
        Err(_) => return None,
    };
    Some((at, preview))
}

/// `None`: there are none.
async fn paint(connection: Connection, at: At) -> Option<(At, Colours)> {
    let called = connection.call("pick.colours".to_owned(), at.args()).await;
    let colours = called.ok()?.result.remove("colours")?;
    let colours: Colours = serde_json::from_value(colours).ok()?;
    (!colours.marks.is_empty()).then_some((at, colours))
}

fn lines(result: &Map<String, Value>) -> Preview {
    let rows = result.get("rows").and_then(Value::as_array);
    let rows = rows.into_iter().flatten().filter_map(Value::as_str);
    let rows: Vec<_> = rows.map(str::to_owned).collect();
    let first = result.get("first").and_then(Value::as_u64).unwrap_or(1);
    match result.get("is").and_then(Value::as_str) {
        Some("lines") if rows.is_empty() && first > 1 => {
            Preview::Nothing("The file is shorter now, without this line.")
        }
        Some("lines") if rows.is_empty() => Preview::Nothing("This file is empty."),
        Some("lines") => Preview::Lines { first, rows },
        _ => Preview::Nothing("This file is not a text."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::HERE;

    fn search() -> (Search, Reader) {
        let project = HERE.on(ProjectId(1));
        Search::new(
            PickSource::Files,
            project,
            ("shop", None),
            String::new(),
            0.0,
        )
    }

    fn row(name: &str) -> PickRow {
        PickRow {
            text: name.to_owned(),
            marks: Vec::new(),
            detail: None,
            file: Text::Utf8(format!("/shop/{name}")),
            line: None,
            column: None,
        }
    }

    impl Reader {
        fn gives(&self, text: &str, state: PickState, names: &[&str]) {
            let picked = Picked {
                number: 1,
                state,
                total: names.len() as u64,
                rows: names.iter().map(|name| row(name)).collect(),
                missing: Vec::new(),
            };
            let _ = self.told.send(Told::Rows(text.to_owned(), picked));
        }
    }

    fn enter(search: &Search, now: f64) -> Option<&str> {
        search.chosen(now).map(|row| &row.text[..])
    }

    #[test]
    fn enter_opens_the_row_that_one_saw() {
        let (mut search, reader) = search();
        assert_eq!(enter(&search, 0.0), None);
        reader.gives("", PickState::Done, &["a", "b"]);
        search.take(0.0, false, false);
        // The new rows are not here yet, and an empty start of them takes nothing away.
        search.typed("x", 1.0);
        reader.gives("x", PickState::Runs, &[]);
        assert_eq!(search.take(1.0, false, false), (true, false));
        assert_eq!(enter(&search, 1.0), Some("a"));
        // Those of a text from before come too late.
        search.typed("xy", 1.1);
        reader.gives("x", PickState::Done, &["old"]);
        search.take(1.2, false, false);
        assert_eq!(enter(&search, 1.2), Some("a"));
        reader.gives("xy", PickState::Runs, &["c"]);
        assert_eq!(search.take(1.3, false, false), (true, true));
        assert_eq!(enter(&search, 1.3), Some("c"));
        // A better one comes in the moment of the key.
        reader.gives("xy", PickState::Done, &["better", "c"]);
        search.take(2.0, false, false);
        assert_eq!(enter(&search, 2.1), Some("c"));
        assert_eq!(enter(&search, 2.2), Some("better"));
    }

    #[test]
    fn a_row_that_one_went_to_stays_chosen() {
        let (mut search, reader) = search();
        reader.gives("", PickState::Runs, &["a", "b"]);
        search.take(0.0, false, false);
        search.step(1);
        reader.gives("", PickState::Done, &["new", "a", "b"]);
        search.take(1.0, false, false);
        assert_eq!((search.at, enter(&search, 1.0)), (2, Some("b")));
        assert_eq!(search.step(1), 0);
        assert_eq!(search.step(-1), 2);
        assert_eq!(search.step(-9), 0);
        // The wheel went far away, and one can go on from the chosen row.
        search.take(3.0, false, false);
        (search.first, search.total) = (100, 200);
        assert_eq!(enter(&search, 4.0), Some("new"));
        search.step(1);
        assert_eq!(enter(&search, 4.0), None);
    }

    #[test]
    fn it_says_what_does_not_answer() {
        let (mut search, reader) = search();
        assert_eq!(search.next_look(), Some(SLOW));
        assert_eq!(search.take(1.9, false, false), (false, false));
        assert_eq!(search.take(2.0, false, false), (true, false));
        assert_eq!(search.slow, Slow::Disk);
        // Also while one types on.
        search.typed("x", 2.1);
        search.take(2.1, true, false);
        assert_eq!(search.slow, Slow::Line);
        reader.gives("x", PickState::Done, &["a"]);
        search.take(3.0, false, false);
        assert_eq!((search.slow, search.next_look()), (Slow::No, None));
    }
}
