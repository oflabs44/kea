//! What the panel shows of a server: the files of a project, or the lines in them that have a text. The server searches
//! ([decision 11](../../../docs/decisions/11-the-picker.md)), and this keeps the rows that one sees and says when nothing
//! comes. The field is Kea's own, so a letter shows at once, also over a slow line.

mod colours;
mod view;

use std::pin::Pin;

use kea_client::{
    Colours, Connection, Error, Pick, PickRow, PickSource, PickState, Picked, ProjectId,
    QuestionId, Reason, Text,
};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};

use crate::link::{Line, Wake, clean};
use crate::machine::On;
use crate::panel::{Choice, Edit, Reply, step};

pub use view::has_preview;

/// So many rows come at once: some above those that one sees, and more below.
const ROWS: u64 = 200;
const ABOVE: usize = 60;

/// The question is gone.
const NOBODY: &str = "Nobody asks this any more.";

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

/// What a preview is of.
#[derive(Clone, PartialEq)]
enum At {
    File {
        file: Text,
        line: Option<u64>,
    },
    /// The text that a program gave with this row of its question, if it gave one.
    Row(QuestionId, u64),
}

impl At {
    fn args(&self) -> Map<String, Value> {
        let args = match self {
            At::File { file, line } => vec![
                Some(("file", json!(file))),
                line.map(|l| ("line", json!(l))),
            ],
            At::Row(question, row) => vec![
                Some(("question", json!(question))),
                Some(("first", json!(row))),
                Some(("limit", json!(1))),
            ],
        };
        let args = args.into_iter().flatten();
        args.map(|(name, value)| (name.to_owned(), value)).collect()
    }

    fn line(&self) -> Option<u64> {
        match self {
            At::File { line, .. } => *line,
            At::Row(..) => None,
        }
    }
}

/// What a program asks, above its rows.
#[derive(Debug, Clone, PartialEq)]
struct Heading {
    title: String,
    own_words: bool,
    /// Some row has something to show beside the list.
    previews: bool,
    /// The number of a row, from 1.
    recommended: Option<usize>,
    total: usize,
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
    Heading(Heading),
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
    /// `None`: a question has its rows itself.
    pub project: On<Option<ProjectId>>,
    /// What the field asks for when it is empty.
    pub asks: String,
    /// Of a question. `None`: it is not here yet, or this is none.
    heading: Option<Heading>,
    /// Until then, nobody has read a question that opened by itself, and Enter was meant for the shell.
    pub enter_from: f64,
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
    /// What the server does not know.
    note: Option<String>,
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
    project: Option<ProjectId>,
    wants: watch::Receiver<Wants>,
    told: mpsc::UnboundedSender<Told>,
}

impl Search {
    /// `text`: what is in the field at the start.
    pub fn new(
        source: PickSource,
        project: On<Option<ProjectId>>,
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
            PickSource::Symbols => format!("Find a function, a type, or the like in {place}"),
            PickSource::Outline => "Find a symbol of this file".to_owned(),
            PickSource::Diagnostics => format!("Find an error or a warning in {place}"),
            PickSource::Changed | PickSource::ChangedAt(_) => {
                format!("Find a changed file in {place}")
            }
            PickSource::Comments => format!("Find a comment in {place}"),
            PickSource::List(_) => format!("Find in the list of the editor in {place}"),
            PickSource::Question(_) => String::new(),
        };
        let search = Search {
            source,
            project,
            asks,
            heading: None,
            enter_from: now,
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
            note: None,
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
                Told::Heading(heading) => {
                    self.asks = match (heading.total, heading.own_words) {
                        (0, _) => "Type an answer",
                        (_, true) => "Find an answer, or type your own",
                        (_, false) => "Find an answer",
                    }
                    .to_owned();
                    self.heading = Some(heading);
                }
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

    /// The question that this shows.
    pub fn question(&self) -> Option<On<QuestionId>> {
        match self.source {
            PickSource::Question(id) => Some(self.project.machine.on(id)),
            _ => None,
        }
    }

    /// The project or the question is gone, and its rows are of no use here. False: it says something already.
    pub fn is_over(&mut self) -> bool {
        if matches!(self.far, Far::Failed(_)) {
            return false;
        }
        let why = match self.source {
            PickSource::Question(_) => NOBODY,
            _ => "This project is not there any more.",
        };
        self.far = Far::Failed(why.to_owned());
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
        self.note = picked.says;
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
            // Before one types, the one that the program would take is chosen.
            let is_unasked = self.wants.borrow().text.trim().is_empty();
            let recommended = self.heading.as_ref().filter(|_| is_unasked);
            let recommended = recommended.and_then(|heading| heading.recommended);
            // Where the list of Neovim is.
            let current = || {
                self.rows
                    .iter()
                    .position(|row| is_unasked && row.recommended)
            };
            let at = recommended.map_or_else(current, |row| Some(row.saturating_sub(1)));
            let at = at.unwrap_or(0).min(self.last());
            (self.at, self.kept, self.before) = (at, None, None);
            return true;
        }
        if let Some(chosen) = chosen {
            let is_it = |row: &PickRow| {
                (&row.file, row.line, row.row) == (&chosen.file, chosen.line, chosen.row)
            };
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
        self.at = self.at.min(self.last());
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

    /// The words of the person are the row after all others, when the question takes them.
    fn own_words(&self) -> Option<String> {
        self.heading.as_ref().filter(|heading| heading.own_words)?;
        let words = self.wants.borrow().text.trim().to_owned();
        let is_over = matches!(self.far, Far::Failed(_));
        (!words.is_empty() && !is_over).then_some(words)
    }

    /// The last row that one can choose.
    fn last(&self) -> usize {
        (self.total + usize::from(self.own_words().is_some())).saturating_sub(1)
    }

    /// What Enter does with the row that the person saw. `is_split`: a file gets a pane of its own.
    pub fn enter(&self, is_split: bool, now: f64) -> Option<Choice> {
        let Some(question) = self.question() else {
            return Some(Choice::Edit(self.edit(self.chosen(now)?, is_split)?));
        };
        // Else the answer would be a row of the letters before.
        if now < self.enter_from || self.of.as_ref() != Some(&self.wants.borrow().text) {
            return None;
        }
        let reply = match self.own_words().filter(|_| self.at >= self.total) {
            Some(words) => Reply::Words(words),
            None => Reply::Row(self.picked()?.row?),
        };
        Some(Choice::Answer(question, reply))
    }

    fn chosen(&self, now: f64) -> Option<&PickRow> {
        match &self.before {
            Some((row, changed)) if now < changed + UNSEEN => Some(row),
            _ => self.picked(),
        }
    }

    /// `is_split`: in a pane of its own.
    fn edit(&self, row: &PickRow, is_split: bool) -> Option<Edit> {
        Some(Edit {
            machine: self.project.machine,
            file: row.file.clone()?,
            line: row.line,
            column: row.column,
            row: row.row,
            is_split,
        })
    }

    /// Goes some rows on. After the last one comes the first, but not for a whole page.
    pub fn step(&mut self, by: isize) -> usize {
        self.at = step(self.at, by, self.last());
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

    /// Where the preview of this row comes from.
    fn at_of(&self, row: &PickRow) -> Option<At> {
        if let Some(file) = row.file.clone() {
            return Some(At::File {
                file,
                line: row.line,
            });
        }
        Some(At::Row(self.question()?.id, row.row?))
    }

    /// Whether the rows have something to show beside the list.
    fn previews(&self) -> bool {
        let heading = self.heading.as_ref();
        self.question().is_none() || heading.is_some_and(|heading| heading.previews)
    }

    fn wants_preview(&self, has_preview: bool) {
        let row = self.picked().filter(|_| self.previews());
        let at = row.and_then(|row| self.at_of(row));
        // A text has its place in each window.
        let at = at.filter(|at| has_preview || matches!(at, At::Row(..)));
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
    async fn open(&self, connection: &Connection) -> Result<Pick, Error> {
        if let PickSource::Question(id) = self.source {
            let args = [("question", json!(id)), ("limit", json!(0))];
            let args = args.map(|(name, value)| (name.to_owned(), value));
            let called = connection.call("pick.question".to_owned(), Map::from_iter(args));
            let result = called.await?.result;
            let is = |name: &str| result.get(name) == Some(&json!(true));
            let number = |name: &str| result.get(name)?.as_u64()?.try_into().ok();
            let title = result.get("title").and_then(Value::as_str);
            let _ = self.told.send(Told::Heading(Heading {
                title: title.unwrap_or_default().to_owned(),
                own_words: is("own_words"),
                previews: is("previews"),
                recommended: number("recommended"),
                total: number("total").unwrap_or(0),
            }));
        }
        connection.pick(self.source, self.project).await
    }

    async fn show(&mut self, connection: &Connection, wake: &Wake) -> Stop {
        let mut pick = match self.open(connection).await {
            Ok(pick) => pick,
            Err(Error::Refused(refused)) => {
                return Stop::Refused(match refused.reason {
                    Reason::UnknownMessage => "The Kea there needs an update for this.".to_owned(),
                    Reason::NoSuchQuestion => NOBODY.to_owned(),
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
    let command = match at {
        At::File { .. } => "pick.preview",
        At::Row(..) => "pick.question",
    };
    let preview = match connection.call(command.to_owned(), at.args()).await {
        Ok(called) if matches!(at, At::Row(..)) => {
            let row = called.result.get("rows").and_then(|rows| rows.get(0));
            let text = row.and_then(|row| row.get("preview")?.as_str());
            let rows = text.unwrap_or_default().lines().map(str::to_owned);
            let rows = rows.collect();
            Preview::Lines { first: 1, rows }
        }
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
    if matches!(at, At::Row(..)) {
        return None;
    }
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
        let project = HERE.on(Some(ProjectId(1)));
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
            file: Some(Text::Utf8(format!("/shop/{name}"))),
            ..PickRow::default()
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
                says: None,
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
    fn enter_answers_only_what_one_could_read() {
        let source = PickSource::Question(QuestionId(7));
        let place = ("", None);
        let (mut search, reader) = Search::new(source, HERE.on(None), place, String::new(), 0.0);
        search.enter_from = 0.5;
        let picked = Picked {
            number: 1,
            state: PickState::Done,
            total: 1,
            rows: vec![PickRow {
                row: Some(1),
                ..row("a")
            }],
            missing: Vec::new(),
            says: None,
        };
        let _ = reader.told.send(Told::Rows(String::new(), picked));
        search.take(0.1, false, false);
        // It was meant for the shell.
        assert_eq!(search.enter(false, 0.4), None);
        let answer = Choice::Answer(HERE.on(QuestionId(7)), Reply::Row(1));
        assert_eq!(search.enter(false, 0.5), Some(answer));
        // These rows are of the letters before.
        search.typed("x", 1.0);
        assert_eq!(search.enter(false, 1.0), None);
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
