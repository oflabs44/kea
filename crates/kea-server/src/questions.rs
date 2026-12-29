//! Questions to the person: a program gives rows, a window shows them in the picker, and the program gets the
//! answer. The state says only that a question waits. Its text goes to who asks for it.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{SystemTime, UNIX_EPOCH};

use kea_protocol::client::PickRow;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Need, Notified, PaneId, PaneStatus, Question, QuestionId, Reported, Status,
};
use kea_protocol::text::Text;
use tokio::time::timeout;

use crate::core::{Core, Draft};
use crate::engine::one_line;
use crate::model::{Model, PaneRef, Refusal, refuse};
use crate::pick::{harmless, preview};
use crate::registry::{Answer, Registry, Time, choices, fields};
use crate::sys;

/// So many can wait at once. The answers of as many are kept.
const MOST: usize = 32;
const MOST_ROWS: usize = 100_000;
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
    Answered(Answered),
}

impl Model {
    /// Those that wait, as rows of the notifications.
    pub fn notified_questions(&self) -> impl Iterator<Item = Notified> {
        self.waiting().filter_map(|asked| match &asked.is {
            Is::Waiting(asks) => Some(Notified::Question {
                question: asked.question.id,
                pane: asked.question.pane,
                title: asks.title.clone(),
                since: asked.since,
            }),
            Is::Answered(_) => None,
        })
    }

    fn waiting(&self) -> impl Iterator<Item = &Asked> {
        (self.questions.iter()).filter(|asked| matches!(asked.is, Is::Waiting(_)))
    }

    pub fn open_questions(&self) -> Vec<Question> {
        self.waiting().map(|asked| asked.question).collect()
    }

    /// What the programs say that they do. A pane whose question waits needs the person. One that says so itself keeps
    /// its own words, such as that it waits for a permission.
    pub fn shown_statuses(&self) -> Vec<PaneStatus> {
        let mut statuses = self.statuses.clone();
        // The first question of a pane is the last one here.
        for asked in self.waiting().collect::<Vec<_>>().into_iter().rev() {
            let pane = asked.question.pane;
            let mut own = self.statuses.iter().filter(|status| status.pane == pane);
            if own.any(|own| matches!(own.reported.status, Status::Blocked { .. })) {
                continue;
            }
            let at = statuses.iter().position(|status| status.pane == pane);
            let reported = Reported {
                status: Status::Blocked {
                    kind: Some(Need::Question),
                },
                app: at.and_then(|at| statuses[at].reported.app.clone()),
                asks: match &asked.is {
                    Is::Waiting(asks) => {
                        one_line(&asks.title.chars().take(120).collect::<String>())
                    }
                    Is::Answered(_) => None,
                },
                model: None,
                context: None,
                since: Some(asked.since),
            };
            match at {
                Some(at) => statuses[at].reported = reported,
                None => statuses.push(PaneStatus { pane, reported }),
            }
        }
        for status in &mut statuses {
            let linked = self.linked.get(&status.pane).cloned().unwrap_or_default();
            status.reported.model = linked.model;
            status.reported.context = linked.context;
        }
        statuses
    }

    /// A question goes with the program that asked.
    pub fn forget_questions(&mut self) {
        let mut questions = std::mem::take(&mut self.questions);
        questions.retain(|asked| self.runs(asked.question.pane));
        self.questions = questions;
    }

    fn asked(&self, id: QuestionId) -> Result<&Asked, Refusal> {
        let asked = self.questions.iter().find(|asked| asked.question.id == id);
        asked.ok_or_else(gone)
    }

    pub fn pane_that_asks(&self, id: QuestionId) -> Result<PaneId, Refusal> {
        self.asked(id).map(|asked| asked.question.pane)
    }

    pub fn asks(&self, id: QuestionId) -> Result<Arc<Asks>, Refusal> {
        match &self.asked(id)?.is {
            Is::Waiting(asks) => Ok(asks.clone()),
            Is::Answered(_) => Err(gone()),
        }
    }

    /// `None`: it waits.
    fn answered(&self, id: QuestionId) -> Result<Option<Answered>, Refusal> {
        match &self.asked(id)?.is {
            Is::Waiting(_) => Ok(None),
            Is::Answered(answered) => Ok(Some(answered.clone())),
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

/// Ends a question that a person typed with its command. That of an agent ends after some minutes, and the person
/// answers later.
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
    let typed_in = (args.typed).and_then(|process| sys::session_of(process.try_into().ok()?));
    // An agent, `tmux`, and an editor have terminals of their own in the one of the pane, with other keys.
    let typed = |model: &Model, pane| {
        typed_in.and_then(|leader| model.pane_of_process(leader)) == Some(pane)
    };
    ask(&core, asks, &args.pane, typed, args.timeout).await
}

/// Which row the person chooses, from 0, at the pane where they work. `None`: they said no.
pub async fn which(
    core: &Arc<Core>,
    pane: PaneId,
    title: String,
    rows: Vec<PickRow>,
) -> Result<Option<usize>, Refusal> {
    let asks = Asks {
        title,
        rows,
        own_words: false,
    };
    let answer = ask(core, asks, &PaneRef::Id(pane), |_, _| true, None).await?;
    Ok(answer.result.row.map(|row| row as usize - 1))
}

/// `typed`: whether the person asked for it in this pane, so that it opens at once.
async fn ask(
    core: &Arc<Core>,
    asks: Asks,
    pane: &PaneRef,
    typed: impl FnOnce(&Model, PaneId) -> bool,
    limit: Option<Time>,
) -> Result<Answer<Answered>, Refusal> {
    if core.windows.load(Relaxed) == 0 {
        return refuse(
            Reason::NoWindow,
            "no window of Kea is open, so nobody would see it",
        );
    }
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let (id, typed) = core.act(|draft| {
        let model = &mut draft.model;
        let pane = model.resolve(pane)?;
        if !model.runs(pane) {
            return refuse(Reason::NoSuchPane, "no program runs in this pane");
        }
        if model.waiting().count() >= MOST {
            return refuse(Reason::NoRoom, format!("{MOST} questions wait already"));
        }
        let typed = typed(model, pane);
        let id = QuestionId(model.id());
        model.questions.push(Asked {
            question: Question { id, pane, typed },
            since: since.map_or(0, |since| since.as_secs()),
            is: Is::Waiting(Arc::new(asks)),
        });
        Ok((id, typed))
    })?;
    let _held = typed.then(|| Held(core.clone(), id));
    answer_to(core, id, typed, limit).await
}

async fn wait(core: Arc<Core>, args: Wait) -> Result<Answer<Answered>, Refusal> {
    let id = match (args.question, args.pane) {
        (Some(id), _) => QuestionId(id),
        (None, Some(pane)) => core.look(|model| {
            let pane = model.resolve(&pane)?;
            let mut asked = model.questions.iter().rev();
            let last = asked.find(|asked| asked.question.pane == pane);
            last.map(|asked| asked.question.id).ok_or_else(gone)
        })?,
        (None, None) => return refuse(Reason::InvalidParams, "`question` is missing"),
    };
    answer_to(&core, id, false, args.timeout).await
}

/// `typed`: the question ends with this command.
async fn answer_to(
    core: &Core,
    id: QuestionId,
    typed: bool,
    limit: Option<Time>,
) -> Result<Answer<Answered>, Refusal> {
    let answered = core.until(|model| !matches!(model.answered(id), Ok(None)));
    let is_late = match limit {
        Some(Time(limit)) => timeout(limit, answered).await.is_err(),
        None => {
            answered.await;
            false
        }
    };
    if is_late {
        // After a crash, a number that is not on the disk comes again, and this names it.
        if !typed {
            core.settled().await;
        }
        let why = match typed {
            true => "nobody answered in this time".to_owned(),
            false => format!(
                "nobody answered yet, and the question stays. 'kea pick wait {0}' waits for the answer again, and \
                 'kea pick cancel {0}' takes the question back",
                id.0
            ),
        };
        return refuse(Reason::TimeLimit, why);
    }
    let answered = core.look(|model| model.answered(id))?;
    Ok(answered.ok_or_else(gone)?.into())
}

fn answer(draft: &mut Draft, args: Give) -> Result<Nothing, Refusal> {
    let id = QuestionId(args.question);
    let asks = draft.model.asks(id)?;
    let wrong = |why| refuse(Reason::InvalidParams, why);
    let (answer, value) = match (args.row, args.words, args.no == Some(true)) {
        (Some(row), None, false) => {
            let at = usize::try_from(row).ok().and_then(|row| row.checked_sub(1));
            let Some(found) = at.and_then(|at| asks.rows.get(at)) else {
                return wrong("the question has no such `row`");
            };
            (Said::Row, found.value.clone())
        }
        (None, Some(_), false) if !asks.own_words => {
            return wrong("this question takes only one of its rows");
        }
        (None, Some(words), false) => (Said::Words, Some(words)),
        (None, None, true) => (Said::No, None),
        _ => return wrong("give one of `row`, `words`, and `no`"),
    };
    let questions = &mut draft.model.questions;
    if let Some(asked) = questions.iter_mut().find(|asked| asked.question.id == id) {
        let row = args.row;
        asked.is = Is::Answered(Answered { answer, row, value });
    }
    let mut answered = questions
        .iter()
        .filter(|asked| matches!(asked.is, Is::Answered(_)) && asked.question.id != id);
    if answered.clone().count() >= MOST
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
        own_words: asks.own_words,
        previews: (asks.rows.iter()).any(|row| row.file.is_some() || row.preview.is_some()),
        recommended: recommended.and_then(|row| row.row),
        total: asks.rows.len() as u64,
        rows: rows.collect(),
    })
}

/// What the person said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        /// The rows, one on each line. Without it, the command line reads them from its standard input. When the first one begins with `{`, each line is JSON: `text`, and optional `detail` (quiet, at the right), `value` (printed in place of `text`), `recommended` (true: chosen at the start), and `file` and `line` or a text as `preview` (shown beside the list). Such as `{"text": "main", "detail": "2 days old", "recommended": true}`
        rows: Option<String>,
        /// The person can also answer in their own words. `--json` says whether they did
        own_words: Option<bool>,
        /// How long to wait at most, such as 90s or 5m. Without it, there is no limit
        timeout: Option<Time>,
        /// The pane that asks
        pane: PaneRef,
        /// Where a relative `file` starts. The command line gives its own folder
        base: Option<Text>,
        /// The process of this command, when the person typed it. Then the question opens at once when the pane has the keys, and ends with the command. The command line finds this out itself
        typed: Option<u64>,
    }

    struct Wait {
        /// The question. Without it: the last one of the pane
        question: Option<u64>,
        /// How long to wait at most, such as 90s or 5m. Without it, there is no limit
        timeout: Option<Time>,
        /// The pane that asked. Without it, in a pane of Kea: that pane
        pane: Option<PaneRef>,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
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
