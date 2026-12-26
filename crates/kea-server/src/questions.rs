//! Questions to the person: a program gives rows, a window shows them in the picker, and the program gets the
//! answer. The state says only that a question waits. Its text goes to who asks for it.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{SystemTime, UNIX_EPOCH};

use kea_protocol::client::PickRow;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Need, PaneId, PaneStatus, Question, QuestionId, Reported, Status};
use kea_protocol::text::Text;
use tokio::time::timeout;

use crate::core::{Core, Draft};
use crate::model::{Model, PaneRef, Refusal, refuse};
use crate::pick::{harmless, preview};
use crate::registry::{Answer, Registry, Time, choices, fields};

/// So many can wait at once. The answers of as many are kept.
const MOST: usize = 32;
const MOST_ROWS: usize = 100_000;
const MOST_BYTES: usize = 3 << 20;
/// In characters. What is longer is cut, but never the value that the program gets.
const LONGEST_ROW: usize = 300;
const LONGEST_TITLE: usize = 4000;
/// Of one answer in a message, about.
const MOST_SHOWN: usize = 1 << 20;

/// What a program asks.
#[derive(Debug, PartialEq, Eq)]
pub struct Asks {
    title: String,
    pub rows: Vec<PickRow>,
    own_words: bool,
}

/// A question that somebody asked. It is never saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    question: Question,
    /// In seconds since 1970.
    since: u64,
    is: Is,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Is {
    Waiting(Arc<Asks>),
    /// The program can fetch it later, because its command can have ended before.
    Answered(Reply),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Reply {
    /// Its number, and its value.
    Row(u64, String),
    Words(String),
    No,
}

impl Model {
    fn waiting(&self) -> impl Iterator<Item = &Asked> {
        (self.questions.iter()).filter(|asked| matches!(asked.is, Is::Waiting(_)))
    }

    pub fn open_questions(&self) -> Vec<Question> {
        self.waiting().map(|asked| asked.question).collect()
    }

    /// What the programs say that they do. A pane whose question waits needs the person, whatever it says itself.
    pub fn shown_statuses(&self) -> Vec<PaneStatus> {
        let mut statuses = self.statuses.clone();
        // The first question of a pane is the last one here.
        for asked in self.waiting().collect::<Vec<_>>().into_iter().rev() {
            let Some(pane) = asked.question.pane else {
                continue;
            };
            let at = statuses.iter().position(|status| status.pane == pane);
            let reported = Reported {
                status: Status::Blocked {
                    kind: Some(Need::Question),
                },
                app: at.and_then(|at| statuses[at].reported.app.clone()),
                since: Some(asked.since),
            };
            match at {
                Some(at) => statuses[at].reported = reported,
                None => statuses.push(PaneStatus { pane, reported }),
            }
        }
        statuses
    }

    /// A question goes with the program that asked.
    pub fn forget_questions(&mut self) {
        let mut questions = std::mem::take(&mut self.questions);
        questions.retain(|asked| asked.question.pane.is_none_or(|pane| self.runs(pane)));
        self.questions = questions;
    }

    fn asked(&self, id: QuestionId) -> Result<&Asked, Refusal> {
        let asked = self.questions.iter().find(|asked| asked.question.id == id);
        asked.ok_or_else(gone)
    }

    pub fn asks(&self, id: QuestionId) -> Result<Arc<Asks>, Refusal> {
        match &self.asked(id)?.is {
            Is::Waiting(asks) => Ok(asks.clone()),
            Is::Answered(_) => Err(gone()),
        }
    }

    fn reply(&self, id: QuestionId) -> Option<Result<Reply, Refusal>> {
        match self.asked(id).map(|asked| &asked.is) {
            Ok(Is::Waiting(_)) => None,
            Ok(Is::Answered(reply)) => Some(Ok(reply.clone())),
            Err(refusal) => Some(Err(refusal)),
        }
    }

    fn take_back(&mut self, id: QuestionId) {
        self.questions.retain(|asked| asked.question.id != id);
    }
}

fn gone() -> Refusal {
    let why = "nobody asks this question any more: it was answered or taken back, or its pane or the server ended";
    Refusal::new(Reason::NoSuchQuestion, why)
}

/// The rows of a text, each on a line of its own: as it is, or as JSON when the text begins with `{`. `base`: where a
/// relative path starts.
fn rows(text: &str, base: Option<&Text>) -> Result<Vec<PickRow>, Refusal> {
    let wrong = |why: String| Refusal::new(Reason::InvalidParams, why);
    if text.len() > MOST_BYTES {
        return Err(wrong("the rows have more than 3 MiB".to_owned()));
    }
    let is_json = text.trim_start().starts_with('{');
    let mut rows = Vec::new();
    let lines = text.lines().enumerate();
    for (at, line) in lines.filter(|(_, line)| !line.trim().is_empty()) {
        if rows.len() == MOST_ROWS {
            return Err(wrong(format!("there are more than {MOST_ROWS} rows")));
        }
        let mut row = match is_json {
            false => PickRow {
                text: line.to_owned(),
                ..PickRow::default()
            },
            true => serde_json::from_str(line).map_err(|why| {
                // Its own line is always the first one.
                let why = why
                    .to_string()
                    .replace(" at line 1 column ", ", at character ");
                wrong(format!("line {} is no row: {why}", at + 1))
            })?,
        };
        row.value.get_or_insert_with(|| row.text.clone());
        row.row = Some(rows.len() as u64 + 1);
        row.marks = Vec::new();
        row.text = short(&row.text);
        row.detail = row.detail.as_deref().map(short);
        row.icon = row.icon.as_deref().map(short);
        row.preview = row.preview.as_deref().map(preview::text);
        if let Some(file) = row.file.take() {
            let base = base.map_or_else(OsString::new, |base| base.clone().into());
            let file = PathBuf::from(base).join(OsString::from(file));
            if !file.is_absolute() {
                return Err(wrong(format!(
                    "line {}: `file` must be a whole path",
                    at + 1
                )));
            }
            row.file = Some(file.into_os_string().into());
        }
        rows.push(row);
    }
    Ok(rows)
}

/// One line of a row, safe to show.
fn short(text: &str) -> String {
    harmless(&text.chars().take(LONGEST_ROW).collect::<String>())
}

/// What becomes of a question when nobody waits for its answer any more.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stays {
    /// The command of an agent ends after some minutes, and the person answers later.
    WithPane,
    WithCommand,
}

/// Ends a question with its command.
struct Held(Arc<Core>, QuestionId);

impl Drop for Held {
    fn drop(&mut self) {
        let Held(core, id) = self;
        core.learn(|model| model.take_back(*id));
    }
}

async fn show(core: Arc<Core>, args: Show) -> Result<Answer<Answered>, Refusal> {
    let title = args.title.unwrap_or_default();
    let lines = title.trim().lines().map(harmless);
    let title: String = lines.collect::<Vec<_>>().join("\n");
    let asks = Asks {
        title: title.chars().take(LONGEST_TITLE).collect(),
        rows: rows(&args.rows.unwrap_or_default(), args.base.as_ref())?,
        own_words: args.own_words == Some(true),
    };
    if asks.rows.is_empty() && !asks.own_words {
        let why = "there is no row to pick. They come on the standard input, one on each line";
        return refuse(Reason::InvalidParams, why);
    }
    if core.windows.load(Relaxed) == 0 {
        return refuse(
            Reason::NoWindow,
            "no window of Kea is open, so nobody would see it",
        );
    }
    // Without a pane, nobody could say that it has the keys.
    let typed = args.typed == Some(true) && args.pane.is_some();
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let (id, stays) = core.act(|draft| {
        let model = &mut draft.model;
        let pane = args.pane.as_ref().map(|pane| model.resolve(pane));
        let pane = pane.transpose()?;
        if let Some(pane) = pane
            && !model.runs(pane)
        {
            return refuse(Reason::NoSuchPane, "no program runs in this pane");
        }
        if model.waiting().count() >= MOST {
            return refuse(Reason::NoRoom, format!("{MOST} questions wait already"));
        }
        let id = QuestionId(model.id());
        model.questions.push(Asked {
            question: Question { id, pane, typed },
            since: since.map_or(0, |since| since.as_secs()),
            is: Is::Waiting(Arc::new(asks)),
        });
        let stays = match pane {
            Some(_) if !typed => Stays::WithPane,
            _ => Stays::WithCommand,
        };
        Ok((id, stays))
    })?;
    let _held = (stays == Stays::WithCommand).then(|| Held(core.clone(), id));
    answer_to(&core, id, stays, args.timeout).await
}

async fn wait(core: Arc<Core>, args: Wait) -> Result<Answer<Answered>, Refusal> {
    let id = match (args.question, args.pane) {
        (Some(id), _) => QuestionId(id),
        (None, Some(pane)) => core.look(|model| {
            let pane = Some(model.resolve(&pane)?);
            let mut asked = model.questions.iter().rev();
            let last = asked.find(|asked| asked.question.pane == pane);
            last.map(|asked| asked.question.id).ok_or_else(gone)
        })?,
        (None, None) => return refuse(Reason::InvalidParams, "`question` is missing"),
    };
    answer_to(&core, id, Stays::WithPane, args.timeout).await
}

async fn answer_to(
    core: &Core,
    id: QuestionId,
    stays: Stays,
    limit: Option<Time>,
) -> Result<Answer<Answered>, Refusal> {
    let answered = core.until(|model| model.reply(id).is_some());
    let is_late = match limit {
        Some(Time(limit)) => timeout(limit, answered).await.is_err(),
        None => {
            answered.await;
            false
        }
    };
    if is_late {
        let why = match stays {
            Stays::WithCommand => "nobody answered in this time".to_owned(),
            Stays::WithPane => format!(
                "nobody answered yet, and the question stays. 'kea pick wait {0}' waits for the answer again, and \
                 'kea pick cancel {0}' takes the question back",
                id.0
            ),
        };
        return refuse(Reason::TimeLimit, why);
    }
    let reply = core
        .look(|model| model.reply(id))
        .unwrap_or_else(|| Err(gone()))?;
    let (answer, row, value) = match reply {
        Reply::Row(row, value) => (Said::Row, Some(row), Some(value)),
        Reply::Words(words) => (Said::Words, None, Some(words)),
        Reply::No => (Said::No, None, None),
    };
    Ok(Answered { answer, row, value }.into())
}

fn answer(draft: &mut Draft, args: Give) -> Result<Nothing, Refusal> {
    let id = QuestionId(args.question);
    let asks = draft.model.asks(id)?;
    let wrong = |why| refuse(Reason::InvalidParams, why);
    let reply = match (args.row, args.words, args.no == Some(true)) {
        (Some(row), None, false) => {
            let at = usize::try_from(row).ok().and_then(|row| row.checked_sub(1));
            let Some(found) = at.and_then(|at| asks.rows.get(at)) else {
                return wrong("the question has no such `row`");
            };
            Reply::Row(row, found.value.clone().unwrap_or_default())
        }
        (None, Some(_), false) if !asks.own_words => {
            return wrong("this question takes only one of its rows");
        }
        (None, Some(words), false) => Reply::Words(words),
        (None, None, true) => Reply::No,
        _ => return wrong("give one of `row`, `words`, and `no`"),
    };
    let questions = &mut draft.model.questions;
    if let Some(asked) = questions.iter_mut().find(|asked| asked.question.id == id) {
        asked.is = Is::Answered(reply);
    }
    let mut answered = questions
        .iter()
        .filter(|asked| matches!(asked.is, Is::Answered(_)));
    if answered.clone().count() > MOST
        && let Some(oldest) = answered.next().map(|asked| asked.question.id)
    {
        draft.model.take_back(oldest);
    }
    Ok(Nothing {})
}

fn cancel(draft: &mut Draft, args: Cancel) -> Result<Nothing, Refusal> {
    let id = QuestionId(args.question);
    draft.model.asked(id)?;
    draft.model.take_back(id);
    Ok(Nothing {})
}

fn question(draft: &mut Draft, args: Look) -> Result<Shown, Refusal> {
    let id = QuestionId(args.question);
    let asks = draft.model.asks(id)?;
    let first = usize::try_from(args.first.unwrap_or(1).max(1)).unwrap_or(usize::MAX);
    let limit = args.limit.unwrap_or(50).min(1000) as usize;
    let mut left = MOST_SHOWN;
    let rows = asks
        .rows
        .iter()
        .skip(first - 1)
        .take(limit)
        .map_while(|row| {
            let long = [&row.value, &row.preview].map(|text| text.as_ref().map_or(0, String::len));
            left = left.checked_sub(long[0] + long[1] + 4 * row.text.len())?;
            Some(row.clone())
        });
    let recommended = asks.rows.iter().find(|row| row.recommended);
    Ok(Shown {
        title: asks.title.clone(),
        pane: draft.model.asked(id)?.question.pane,
        own_words: asks.own_words,
        previews: (asks.rows.iter()).any(|row| row.file.is_some() || row.preview.is_some()),
        recommended: recommended.and_then(|row| row.row),
        total: asks.rows.len() as u64,
        rows: rows.collect(),
    })
}

/// What the person said.
#[derive(Clone, Copy)]
enum Said {
    Row,
    Words,
    No,
}

choices! {
    Said { Row = "row", Words = "words", No = "no" }
}

fields! {
    struct Nothing {}

    struct Show {
        /// The question above the rows, in one line or more
        title: Option<String>,
        /// The rows, one on each line. Without it, the command line reads them from its standard input. When the first one begins with `{`, each line is JSON: `text`, and optional `detail` (quiet, at the right), `value` (printed in place of `text`), `recommended` (true: chosen at the start), `file` and `line` or a text as `preview` (shown beside the list), and `icon` (the name of a file that has it, such as `a.rs`). Such as `{"text": "main", "detail": "2 days old", "recommended": true}`
        rows: Option<String>,
        /// The person can also answer in their own words. `--json` says whether they did
        own_words: Option<bool>,
        /// How long to wait at most, such as 90s or 5m. Without it, there is no limit
        timeout: Option<Time>,
        /// The pane that asks. Without it, in a pane of Kea: that pane
        pane: Option<PaneRef>,
        /// Where a relative `file` starts. The command line gives its own folder
        base: Option<Text>,
        /// The person typed this command, so it opens at once when the pane has the keys, and ends with the command. The command line finds this out itself
        typed: Option<bool>,
    }

    struct Wait {
        /// The question. Without it: the last one of the pane
        question: Option<u64>,
        /// How long to wait at most, such as 90s or 5m. Without it, there is no limit
        timeout: Option<Time>,
        /// The pane that asked. Without it, in a pane of Kea: that pane
        pane: Option<PaneRef>,
    }

    struct Answered {
        /// `no`: the person does not want to answer
        answer: Said,
        /// The number of the row, from 1
        row: Option<u64>,
        /// What the row stands for, or the words
        value: Option<String>,
    }

    struct Give {
        /// The question
        question: u64,
        /// The number of a row, from 1
        row: Option<u64>,
        /// An answer in own words, when the question takes one
        words: Option<String>,
        /// No answer: the same as Escape
        no: Option<bool>,
    }

    struct Cancel {
        /// The question
        question: u64,
    }

    struct Look {
        /// The question
        question: u64,
        /// The first row to show, from 1
        first: Option<u64>,
        /// The most rows, up to 1000. Without it: 50
        limit: Option<u64>,
    }

    struct Shown {
        /// What stands above the rows
        title: String,
        /// The pane that asks. Not there for a program outside of Kea
        pane: Option<PaneId>,
        /// It takes an answer in own words too
        own_words: bool,
        /// Some row has a file or a text to show beside the list
        previews: bool,
        /// The number of the row that is chosen at the start
        recommended: Option<u64>,
        /// How many rows there are
        total: u64,
        /// Some of them, whole
        rows: Vec<PickRow>,
    }
}

const ENDS: &str = "The command line ends with 0 for an answer, and prints it. 4: the person said no. 124: the time was \
                    over. 3: no window is open";

pub fn add(all: &mut Registry) {
    let about = "Ask the person: show rows in the picker of the window, and print the one that they choose. The rows come \
                 on the standard input, such as `git branch | kea pick show --title 'Which one?'`. The pane says that it \
                 needs the person, and they open it when they want. The question stays when this command ends first, also \
                 by its `timeout`: `pick wait` gives the answer later";
    all.add_wait("pick.show", &format!("{about}. {ENDS}"), show);
    let about = "Wait for the answer to a question of `pick show`, also when it is there already";
    all.add_wait("pick.wait", &format!("{about}. {ENDS}"), wait);
    all.add(
        "pick.question",
        "Show a question that waits for the person, with its rows",
        question,
    );
    all.add(
        "pick.answer",
        "Answer a question of `pick show`, as the window does. It is for the person, so do this only when they want it",
        answer,
    );
    all.add("pick.cancel", "Take a question of `pick show` back", cancel);
}
