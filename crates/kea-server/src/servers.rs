//! What the language servers in the editors know, for agents: diagnostics, and places in the code. Neovim asks them
//! (`servers.lua`), and this waits and puts together what several Neovims say.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use kea_nvim::Value;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    AskedServer, CheckedBy, CheckedFile, Diagnosis, Diagnostic, Disk, Doubt, FoundPlace, Places,
    Reply, Severity, Symbol, Truth, WorkerId,
};
use kea_protocol::text::Text;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

use crate::commands::{names_of, not_open};
use crate::core::Core;
use crate::editor::{self, Editor, file, makes_no_sense, spot, text};
use crate::hears::HeardFolders;
use crate::model::{PaneRef, Refusal, refuse};
use crate::pick::harmless;
use crate::registry::{Answer, Registry, Time, fields};

/// How long an agent waits when it does not say it.
const WAIT: Duration = Duration::from_secs(10);
/// The pause between two looks: it grows from the first to the second.
const LOOK: (Duration, Duration) = (Duration::from_millis(20), Duration::from_millis(100));
/// The rows of a list.
const ROWS: u64 = 100;
/// So many of the longest have room in one message.
const MOST_ROWS: u64 = 1000;
/// Of a picker, which can look for letters in them.
const MOST_PICKED: u64 = 5000;

pub fn add(all: &mut Registry) {
    all.add_wait(
        "editor.diagnostics",
        "The errors and warnings of the language servers, for the files that editors have open. `word` says what the \
         list is worth: `fresh` (sure), `settled` (likely), or `not_known`. It waits for the servers, and first reads \
         files again that changed on the disk",
        diagnostics,
    );
    all.add_wait(
        "editor.definition",
        "Where the thing at a place is defined, by the language servers of an open file",
        definition,
    );
    all.add_wait(
        "editor.references",
        "Where the thing at a place is used, by the language servers of an open file",
        references,
    );
    all.add_wait(
        "editor.symbols",
        "The functions, types, and other symbols of an open file, by its language servers",
        symbols,
    );
}

fields! {
    struct Diagnostics {
        /// A pane of the project whose open files to list
        pane: PaneRef,
        /// Only this file, of any project
        file: Option<Text>,
        /// How long to wait for the servers at most, such as 30s or 0. Without it: 10s
        timeout: Option<Time>,
        /// The most rows to give, up to 1000. Without it: 100
        limit: Option<u64>,
    }

    struct Diagnosed {
        /// The word, the list, and each file with its servers
        diagnosis: Diagnosis,
    }

    struct AtPlace {
        /// A file that an editor has open
        file: Text,
        /// The line, from 1
        line: u64,
        /// The column in characters, from 1
        column: u64,
        /// How long to wait for the servers at most, such as 30s. Without it: 10s
        timeout: Option<Time>,
        /// The most rows to give, up to 1000. Without it: 100
        limit: Option<u64>,
    }

    struct OfFile {
        /// A file that an editor has open
        file: Text,
        /// How long to wait for the servers at most, such as 30s. Without it: 10s
        timeout: Option<Time>,
        /// The most rows to give, up to 1000. Without it: 100
        limit: Option<u64>,
    }

    struct Found {
        /// The places, and what each server said
        places: Places,
    }
}

/// A question of an agent. Its number grows, so that Neovim knows an answer that came before it.
struct Question {
    number: u64,
    until: Instant,
    rows: u64,
}

impl Question {
    fn new(timeout: Option<Time>, limit: Option<u64>) -> Result<Question, Refusal> {
        let rows = limit.unwrap_or(ROWS);
        if !(1..=MOST_ROWS).contains(&rows) {
            let why = format!("`limit` is a number from 1 to {MOST_ROWS}");
            return refuse(Reason::InvalidParams, why);
        }
        Ok(Question::with(
            timeout.map_or(WAIT, |Time(time)| time),
            rows,
        ))
    }

    fn with(wait: Duration, rows: u64) -> Question {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Question {
            number: LAST.fetch_add(1, Ordering::Relaxed) + 1,
            until: Instant::now() + wait,
            rows,
        }
    }

    /// Asks one Neovim again and again until nothing can change any more, or the time is over. `None`: it does not
    /// have the file.
    async fn ask(
        &self,
        editor: &Editor,
        function: &str,
        args: Vec<Value>,
    ) -> Result<Option<Vec<Value>>, Refusal> {
        let mut pause = LOOK.0;
        let mut waits = Waits(Some((editor, self.number)));
        loop {
            let is_last = Instant::now() >= self.until;
            let args = [
                vec![self.number.into()],
                args.clone(),
                vec![self.rows.into(), is_last.into()],
            ];
            match editor.asks_only(function, args.concat()).await {
                Ok(Value::Nil) => {
                    waits.0 = None;
                    return Ok(None);
                }
                Ok(Value::Array(said)) => {
                    let can_change = said.first().and_then(Value::as_bool) == Some(true);
                    if !can_change || is_last {
                        waits.0 = None;
                        return Ok(Some(said));
                    }
                }
                Ok(_) => return makes_no_sense(),
                // Somebody types, and is done soon.
                Err(refusal) if refusal.reason == Reason::NoAnswer && !is_last => {}
                Err(refusal) => return Err(refusal),
            }
            sleep(pause.min(self.until.saturating_duration_since(Instant::now()))).await;
            pause = (pause * 2).min(LOOK.1);
        }
    }
}

/// Tells Neovim when nobody waits for an answer any more.
struct Waits<'a>(Option<(&'a Editor, u64)>);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        if let Some((editor, question)) = self.0 {
            editor.tells("forget", vec![question.into()]);
        }
    }
}

fn paths(names: &[Text]) -> Value {
    Value::Array(names.iter().cloned().map(editor::path).collect())
}

// ---- Diagnostics ----

async fn diagnostics(core: Arc<Core>, args: Diagnostics) -> Result<Answer<Diagnosed>, Refusal> {
    let question = Question::new(args.timeout, args.limit)?;
    let worker = core.look(|model| {
        let pane = model.resolve(&args.pane)?;
        Ok::<_, Refusal>(model.look(pane)?.1.cloned())
    });
    // A file can be of any project.
    let worker = if args.file.is_some() { None } else { worker? };
    diagnose(&core, worker, args.file, question).await
}

/// For a picker: what is known now, or once nothing can change any more. The second one says for the person what is not
/// known.
pub async fn known(
    core: &Core,
    worker: Option<WorkerId>,
    is_now: bool,
) -> Result<(Diagnosis, Option<String>), Refusal> {
    let wait = if is_now { Duration::ZERO } else { WAIT };
    let question = Question::with(wait, MOST_PICKED);
    let diagnosis = diagnose(core, worker, None, question)
        .await?
        .result
        .diagnosis;
    let is_open = |file: &&CheckedFile| file.truth != doubt(Doubt::NotOpen);
    let open = diagnosis.files.iter().filter(is_open);
    let (sure, unsure): (Vec<_>, Vec<_>) =
        open.partition(|file| matches!(file.truth, Truth::Fresh | Truth::Settled));
    let other = sure.iter().find(|file| file.disk != Disk::Same);
    let says = match (&sure[..], &unsure[..]) {
        // Of that one nobody knows even the files.
        _ if diagnosis.truth == doubt(Doubt::Busy) => {
            Some("An editor does not answer, so its errors can be missing.".to_owned())
        }
        ([], []) => Some(
            "No editor has a file of this project open, so nobody looked for errors.".to_owned(),
        ),
        (_, []) => other.map(|file| {
            let is = match file.disk {
                Disk::Gone => "gone from the disk",
                Disk::Same | Disk::Newer => "newer on the disk",
            };
            format!(
                "{} is {is}, and this is for the text in the editor.",
                name_of(file)
            )
        }),
        (_, [first, rest @ ..]) => {
            let name = name_of(first);
            let more = if rest.is_empty() {
                String::new()
            } else {
                format!(" and {} more", rest.len())
            };
            let why = match first.truth {
                Truth::NotKnown { why } => why,
                Truth::Fresh | Truth::Settled => Doubt::Busy,
            };
            let why = match why {
                Doubt::NoServer => "no language server runs for it",
                Doubt::Starting => "its language server still starts",
                Doubt::Working | Doubt::Busy => "its language server is still busy",
                Doubt::Failed | Doubt::Ended => "its language server failed",
                _ => "its language server said nothing",
            };
            Some(format!("Not known for {name}{more}: {why}."))
        }
    };
    Ok((diagnosis, says))
}

/// `worker`: whose editors to ask, when `named` is no file.
async fn diagnose(
    core: &Core,
    worker: Option<WorkerId>,
    named: Option<Text>,
    question: Question,
) -> Result<Answer<Diagnosed>, Refusal> {
    let question = Arc::new(question);
    let mut editors = core.editors();
    let names = match &named {
        Some(file) => paths(&names_of(file.clone()).await),
        None => {
            editors.retain(|editor| worker.as_ref().is_some_and(|worker| editor.is_of(worker)));
            Value::Nil
        }
    };
    let mut asked = JoinSet::new();
    for editor in editors {
        let (question, names) = (question.clone(), names.clone());
        asked.spawn(async move { question.ask(&editor, "diagnose", vec![names]).await });
    }
    let (mut files, mut list, mut total, mut busy) = (Vec::new(), Vec::new(), 0, None);
    while let Some(answer) = asked.join_next().await {
        match answer.unwrap_or(Ok(None)) {
            Ok(None) => {}
            Ok(Some(said)) => {
                let Some((its_files, its_list, its_total)) = diagnosed(&said) else {
                    return makes_no_sense();
                };
                files.extend(its_files);
                list.extend(its_list);
                total += its_total;
            }
            Err(refusal) => busy = Some(refusal),
        }
    }
    let is_open = |file: &CheckedFile| !matches!(file.truth, Truth::NotKnown { why } if why == Doubt::NotOpen);
    if let Some(file) = named {
        // Another Neovim can have it open.
        if files.iter().any(is_open) {
            files.retain(is_open);
        } else if let Some(refusal) = busy {
            return Err(refusal);
        } else if files.is_empty() {
            let refusal = not_open(&file).await;
            if !PathBuf::from(std::ffi::OsString::from(file.clone())).is_file() {
                return Err(refusal);
            }
            files.push(CheckedFile {
                file,
                truth: doubt(Doubt::NotOpen),
                unsaved: false,
                disk: Disk::Same,
                servers: Vec::new(),
            });
        }
    }
    let place = |one: &Diagnostic| (one.start.line, one.start.byte);
    list.sort_by(|a, b| {
        let by_file = || path_of(&a.file).cmp(&path_of(&b.file));
        (a.severity.cmp(&b.severity))
            .then_with(by_file)
            .then_with(|| place(a).cmp(&place(b)))
    });
    let folders = core.look(HeardFolders::for_caller);
    files.retain(|file| !folders.hide(&path_of(&file.file)));
    let before = list.len();
    list.retain(|one| !folders.hide(&path_of(&one.file)));
    // Two Neovims can have the same file, and so can two servers.
    list.dedup();
    total -= (before - list.len()) as u64;
    list.truncate(question.rows as usize);
    files.sort_by_cached_key(|file| path_of(&file.file));

    let mut truth = overall(&files);
    let mut notices = Vec::new();
    if let Some(refusal) = busy {
        truth = truth.max(doubt(Doubt::Busy));
        notices.push(format!(
            "an editor did not answer, so what it has is not here: {}",
            refusal.why
        ));
    }
    for file in &files {
        let name = path_of(&file.file).display().to_string();
        match file.disk {
            Disk::Same => {}
            Disk::Newer => notices.push(format!(
                "{name} is newer on the disk than the text that this list is for: the editor has text that is not \
                 saved, or may not read the file, so it kept its own. Only the person can say which one counts"
            )),
            Disk::Gone => notices.push(format!(
                "{name} is gone from the disk. The list is for the text in the editor"
            )),
        }
    }
    if files.is_empty() {
        notices.push("no editor of this project has a file open".to_owned());
    } else if !files.iter().any(is_open) {
        notices.push(
            "no editor has it open, so an error in it can be missing here. 'kea edit' opens it"
                .to_owned(),
        );
    }
    let cut = total > list.len() as u64;
    if cut {
        notices.push(format!(
            "cut here: {} of {total}, the most severe first. '--limit' gives more",
            list.len()
        ));
    }
    let diagnosis = Diagnosis {
        truth,
        list,
        total,
        cut,
        files,
    };
    Ok(Answer {
        result: Diagnosed { diagnosis },
        notices,
    })
}

fn path_of(file: &Text) -> PathBuf {
    std::ffi::OsString::from(file.clone()).into()
}

/// To show, without its folder.
fn name_of(file: &CheckedFile) -> String {
    let name = path_of(&file.file);
    harmless(&name.file_name().unwrap_or_default().to_string_lossy())
}

fn doubt(why: Doubt) -> Truth {
    Truth::NotKnown { why }
}

/// The worst one of the files that a server looks at. Without such a file, nothing is known.
fn overall(files: &[CheckedFile]) -> Truth {
    let has_server = |file: &&CheckedFile| !file.servers.is_empty();
    let looked_at = files.iter().filter(has_server).map(|file| file.truth);
    let others = files.iter().map(|file| file.truth);
    (looked_at.max())
        .or(others.max())
        .unwrap_or(doubt(Doubt::NotOpen))
}

/// The worst one of its servers. One that never sent any does not count beside another one.
fn truth_of(servers: &[CheckedBy]) -> Truth {
    let truths = || servers.iter().map(|server| server.truth);
    let counts = truths().filter(|truth| *truth != doubt(Doubt::NeverSent));
    (counts.max())
        .or(truths().max())
        .unwrap_or(doubt(Doubt::NoServer))
}

/// The words of `servers.lua`.
fn truth(word: &str) -> Option<Truth> {
    Some(match word {
        "fresh" => Truth::Fresh,
        "settled" => Truth::Settled,
        "starting" => doubt(Doubt::Starting),
        "working" => doubt(Doubt::Working),
        "silent" => doubt(Doubt::Silent),
        "failed" => doubt(Doubt::Failed),
        "never_sent" => doubt(Doubt::NeverSent),
        "ended" => doubt(Doubt::Ended),
        _ => return None,
    })
}

fn all<T>(value: &Value, read: impl Fn(&[Value]) -> Option<T>) -> Option<Vec<T>> {
    let rows = value.as_array()?.iter();
    rows.map(|row| read(row.as_array()?)).collect()
}

fn disk(value: &Value) -> Option<Disk> {
    Some(match value.as_str()? {
        "same" => Disk::Same,
        "newer" => Disk::Newer,
        "gone" => Disk::Gone,
        _ => return None,
    })
}

/// What `diagnose` gives: the files, the list, and how many there are.
fn diagnosed(said: &[Value]) -> Option<(Vec<CheckedFile>, Vec<Diagnostic>, u64)> {
    let [_, files, list, total] = said else {
        return None;
    };
    let files = all(files, |row| {
        let [name, is_open, unsaved, on_disk, servers] = row else {
            return None;
        };
        let servers = all(servers, |row| {
            let [name, word] = row else { return None };
            Some(CheckedBy {
                name: text(name)?,
                truth: truth(word.as_str()?)?,
            })
        })?;
        Some(CheckedFile {
            file: file(name)?,
            truth: match is_open.as_bool()? {
                true => truth_of(&servers),
                false => doubt(Doubt::NotOpen),
            },
            unsaved: unsaved.as_bool()?,
            disk: disk(on_disk)?,
            servers,
        })
    })?;
    let list = all(list, |row| {
        let [name, start, end, severity, said, source, code] = row else {
            return None;
        };
        Some(Diagnostic {
            file: file(name)?,
            start: spot(start)?,
            end: spot(end)?,
            severity: match severity.as_u64()? {
                1 => Severity::Error,
                2 => Severity::Warning,
                3 => Severity::Info,
                _ => Severity::Hint,
            },
            text: text(said).unwrap_or_default(),
            source: text(source),
            code: text(code),
        })
    })?;
    Some((files, list, total.as_u64()?))
}

// ---- Places ----

async fn definition(core: Arc<Core>, args: AtPlace) -> Result<Answer<Found>, Refusal> {
    at_place(core, "definition", args).await
}

async fn references(core: Arc<Core>, args: AtPlace) -> Result<Answer<Found>, Refusal> {
    at_place(core, "references", args).await
}

async fn at_place(core: Arc<Core>, kind: &str, args: AtPlace) -> Result<Answer<Found>, Refusal> {
    if args.line == 0 || args.column == 0 {
        return refuse(Reason::InvalidParams, "lines and columns count from 1");
    }
    let question = Question::new(args.timeout, args.limit)?;
    places(core, question, kind, args.file, (args.line, args.column)).await
}

async fn symbols(core: Arc<Core>, args: OfFile) -> Result<Answer<Found>, Refusal> {
    let question = Question::new(args.timeout, args.limit)?;
    places(core, question, "symbols", args.file, (1, 1)).await
}

/// For a picker: the symbols of the file, in its order, or those with nearly this name in the files of the project.
/// Says also for the person what is not known.
pub async fn symbols_for(
    core: &Core,
    worker: Option<WorkerId>,
    of: Of,
) -> Result<(Places, Option<String>), Refusal> {
    let (kind, names) = match of {
        Of::File(file) => ("symbols", paths(&names_of(file).await)),
        Of::Project(name) => ("named", name.into()),
    };
    let question = Arc::new(Question::with(WAIT, MOST_PICKED));
    let mut asked = JoinSet::new();
    for editor in core.editors() {
        if worker.as_ref().is_some_and(|worker| editor.is_of(worker)) {
            let args = vec![kind.into(), names.clone(), 1.into(), 1.into()];
            let question = question.clone();
            asked.spawn(async move { question.ask(&editor, "places", args).await });
        }
    }
    let mut all: Option<Places> = None;
    while let Some(answer) = asked.join_next().await {
        // `None`: another Neovim has the file.
        let Some(said) = answer.unwrap_or(Ok(None))? else {
            continue;
        };
        let Some((places, _)) = found(&said) else {
            return makes_no_sense();
        };
        match &mut all {
            None => all = Some(places),
            Some(all) => {
                all.list.extend(places.list);
                all.servers.extend(places.servers);
                all.cut |= places.cut;
            }
        }
    }
    let Some(places) = all else {
        return refuse(
            Reason::NoEditor,
            "no editor of this project has a file open, so nobody knows its symbols",
        );
    };
    let has = |reply| places.servers.iter().any(|server| server.reply == reply);
    let late = |server: &&AskedServer| !matches!(server.reply, Reply::Answered | Reply::Cannot);
    let says = match places.servers.iter().find(late) {
        Some(late) => why_not(late.reply)
            .map(|why| format!("{} {why}, so more can be missing.", harmless(&late.name))),
        None if has(Reply::Answered) => None,
        None => Some("No language server here knows symbols.".to_owned()),
    };
    Ok((places, says))
}

/// Whose symbols.
pub enum Of {
    File(Text),
    Project(String),
}

async fn places(
    core: Arc<Core>,
    question: Question,
    kind: &str,
    name: Text,
    (line, column): (u64, u64),
) -> Result<Answer<Found>, Refusal> {
    let names = paths(&names_of(name.clone()).await);
    let question = Arc::new(question);
    let mut asked = JoinSet::new();
    for editor in core.editors() {
        let args = vec![kind.into(), names.clone(), line.into(), column.into()];
        let question = question.clone();
        asked.spawn(async move { question.ask(&editor, "places", args).await });
    }
    let answers = |servers: &[AskedServer]| {
        let answered = |server: &&AskedServer| server.reply == Reply::Answered;
        servers.iter().filter(answered).count()
    };
    let (mut best, mut trouble) = (None::<(Places, Disk)>, None);
    while let Some(answer) = asked.join_next().await {
        match answer.unwrap_or(Ok(None)) {
            Ok(None) => {}
            Ok(Some(said)) => {
                let Some(found) = found(&said) else {
                    return makes_no_sense();
                };
                let better =
                    |(best, _): &(Places, Disk)| answers(&found.0.servers) > answers(&best.servers);
                if best.as_ref().is_none_or(better) {
                    best = Some(found);
                }
            }
            Err(refusal) => trouble = Some(refusal),
        }
    }
    let (places, disk) = match (best, trouble) {
        (Some(best), _) => best,
        (None, Some(refusal)) => return Err(refusal),
        (None, None) => return Err(not_open(&name).await),
    };
    let missing: Vec<_> = (places.servers.iter())
        .filter_map(|server| Some(format!("{} {}", server.name, why_not(server.reply)?)))
        .collect();
    // So an empty list always means that a server found nothing.
    if answers(&places.servers) == 0 {
        let why = match missing.is_empty() {
            true => "no language server runs for this file".to_owned(),
            false => format!("no language server answered: {}", missing.join(", ")),
        };
        return refuse(Reason::NoAnswer, why);
    }
    let mut notices = Vec::new();
    if !missing.is_empty() {
        notices.push(format!("more can be missing: {}", missing.join(", ")));
    }
    if disk == Disk::Newer {
        notices.push(
            "the file is newer on the disk than the text in the editor. The places are for the text in the \
             editor"
                .to_owned(),
        );
    }
    if places.cut {
        notices.push(format!(
            "cut here: {} of {}. '--limit' gives more",
            places.list.len(),
            places.total
        ));
    }
    Ok(Answer {
        result: Found { places },
        notices,
    })
}

/// `None`: it answered.
fn why_not(reply: Reply) -> Option<&'static str> {
    match reply {
        Reply::Answered => None,
        Reply::Cannot => Some("cannot do this"),
        Reply::Starting => Some("still starts"),
        Reply::Working => Some("is still at work"),
        Reply::Silent => Some("did not answer in time"),
        Reply::Failed => Some("gave an error"),
        Reply::Ended => Some("has ended"),
    }
}

/// What `places` gives.
fn found(said: &[Value]) -> Option<(Places, Disk)> {
    let [_, servers, list, total, on_disk] = said else {
        return None;
    };
    let servers = all(servers, |row| {
        let [name, state] = row else { return None };
        let reply = match state.as_str()? {
            "answered" => Reply::Answered,
            "cannot" => Reply::Cannot,
            "starting" => Reply::Starting,
            "working" => Reply::Working,
            "silent" => Reply::Silent,
            "failed" => Reply::Failed,
            "ended" => Reply::Ended,
            _ => return None,
        };
        let name = text(name)?;
        Some(AskedServer { name, reply })
    })?;
    let mut list: Vec<FoundPlace> = all(list, |row| {
        let [name, start, end, line, symbol, kind, within] = row else {
            return None;
        };
        Some(FoundPlace {
            file: file(name)?,
            start: spot(start)?,
            end: spot(end)?,
            text: text(line),
            symbol: text(symbol).map(|name| Symbol {
                name,
                kind: text(kind),
                within: text(within),
            }),
        })
    })?;
    let mut total = total.as_u64()?;
    let cut = total > list.len() as u64;
    // Two servers can find the same.
    let mut before = Vec::new();
    list.retain(|place| {
        let key = (place.file.clone(), place.start, place.symbol.clone());
        let is_new = !before.contains(&key);
        before.push(key);
        total -= u64::from(!is_new);
        is_new
    });
    let places = Places {
        list,
        total,
        cut,
        servers,
    };
    Some((places, disk(on_disk)?))
}
