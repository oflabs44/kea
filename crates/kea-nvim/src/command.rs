//! Neovim's command line as data (`ext_cmdline` and `ext_wildmenu`, `:help ui-cmdline`): what is typed after
//! `:`, `/`, or `?`, and what Neovim or Kea offers for it. The server keeps a [`Command`] from Neovim's events and those
//! of `editor.lua`, and a client gets a [`CommandLine`] when it changed.

use rmpv::Value;

use crate::screen::event;

/// The event that a client gets: the parts of a [`CommandLine`], or nothing when none is open.
pub(crate) const COMMAND: &str = "kea_command";
/// Neovim waits for the next key of the command line, so a person sees it. `editor.lua` sends it.
pub const TYPES: &str = "kea_types";
/// The commands of before, the last one first, and which one is chosen, or -1. `editor.lua` sends it.
pub const HISTORY: &str = "kea_history";
/// How many matches the search has, and whether there are more. Without an answer, nothing. `editor.lua` sends it.
pub const MATCHES: &str = "kea_matches";
/// `[are_files]`: what Neovim completes now is files or folders.
pub const FILES: &str = "kea_files";

/// So many rows go to a client, around the chosen one.
const MOST: usize = 50;

/// The command line that is open, and the lines before it of a command that takes several, such as `:function`.
#[derive(Debug, Default)]
pub(crate) struct Command {
    state: State,
    before: Vec<String>,
}

/// `Closed` becomes `Runs` with `cmdline_show`, and that `Waits` when Neovim waits for a key. The end of the lowest
/// level closes it. So a mapping that types a whole command never `Waits`.
#[derive(Debug, Default)]
enum State {
    #[default]
    Closed,
    /// Keys that nobody typed just now go into it.
    Runs(Open),
    Waits(Open),
    /// In the picture of a client: what the server said last.
    Told(CommandLine),
}

/// An open command line. After `Ctrl+R =` there is another one over it.
#[derive(Debug, Default)]
pub(crate) struct Open {
    levels: Vec<Level>,
    list: Option<Offer>,
    /// What Neovim offers are names of files.
    offers_files: bool,
    matches: Option<Matches>,
}

#[derive(Debug)]
struct Level {
    number: u64,
    /// `:`, `/`, `?`, `=`, or empty for a question.
    first: String,
    prompt: String,
    /// As Neovim has it, also with characters that show nothing.
    text: String,
    /// The place of the cursor, in bytes.
    at: usize,
    /// Shows at the cursor while Neovim waits for the rest, such as `"` after `Ctrl+R`.
    pending: Option<String>,
}

/// What can take the place of the text.
#[derive(Debug)]
struct Offer {
    source: Source,
    rows: Vec<String>,
    chosen: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Neovim's own completion.
    Completion,
    /// The same, and each is the name of a file, or of a folder with a `/` at its end.
    Files,
    /// The commands of before.
    History,
}

/// The command line as a person sees it: its highest level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    /// The lines before it, of a command that takes several.
    pub before: Vec<String>,
    pub kind: Kind,
    pub text: String,
    /// The place of the cursor, in bytes. Always between two characters.
    pub at: usize,
    pub pending: Option<String>,
    pub list: Option<List>,
    /// Of a search.
    pub matches: Option<Matches>,
}

/// How many places have what one searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Matches {
    pub count: u64,
    /// Neovim stopped to count.
    pub has_more: bool,
}

impl Matches {
    fn read(count: Option<&Value>, has_more: Option<&Value>) -> Option<Matches> {
        Some(Matches {
            count: count?.as_u64()?,
            has_more: has_more?.as_bool()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Command,
    /// `/`, or `?` when it goes back.
    Search {
        back: bool,
    },
    /// After `Ctrl+R =`. `in_command`: it goes into a command, and else into a search or the text.
    Expression {
        in_command: bool,
    },
    /// Of a script (`input()`) or of Neovim. It has no list.
    Question {
        prompt: String,
    },
}

/// Some of the rows that are offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    pub source: Source,
    /// How many there are, and how many come before `rows`.
    pub all: usize,
    pub before: usize,
    pub rows: Vec<String>,
    /// Among all of them.
    pub chosen: Option<usize>,
}

/// Characters that show nothing by themselves get two that do, as Neovim writes them: `^M`.
fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\0'..='\x1f' => out.extend(['^', char::from(c as u8 + 64)]),
            '\x7f' => out.push_str("^?"),
            _ => out.push(c),
        }
    }
    out
}

/// What a line of Neovim's command line says, without its colours.
fn said(parts: Option<&Value>) -> String {
    let parts = parts.and_then(Value::as_array).into_iter().flatten();
    let parts = parts.filter_map(|part| part.as_array()?.get(1)?.as_str());
    parts.collect()
}

impl Command {
    /// `true`: the event is one of the command line.
    pub(crate) fn event(&mut self, name: &str, args: &[Value]) -> bool {
        match name {
            // `[lines]`, and `[line]`
            "cmdline_block_show" => {
                let lines = args.first().and_then(Value::as_array).into_iter().flatten();
                self.before = lines.map(|line| visible(&said(Some(line)))).collect();
            }
            "cmdline_block_append" => self.before.push(visible(&said(args.first()))),
            "cmdline_block_hide" => self.before.clear(),
            _ => return self.state.event(name, args),
        }
        true
    }

    /// What a person sees now.
    pub(crate) fn seen(&self) -> Option<CommandLine> {
        let line = self.state.seen()?;
        Some(match line.kind {
            // In the picture of a client, the line has them itself.
            Kind::Command if !self.before.is_empty() => CommandLine {
                before: self.before.clone(),
                ..line
            },
            _ => line,
        })
    }
}

impl State {
    fn event(&mut self, name: &str, args: &[Value]) -> bool {
        let number = |i: usize| args.get(i).and_then(Value::as_u64).unwrap_or(0);
        let text = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or_default();
        let index = |i: usize| usize::try_from(number(i)).unwrap_or(0);
        match name {
            // `[content, pos, firstc, prompt, indent, level, hl_id]`
            "cmdline_show" => {
                let said = said(args.first());
                let indent = index(4).min(100);
                self.show(Level {
                    number: number(5),
                    first: text(2).to_owned(),
                    prompt: text(3).to_owned(),
                    text: format!("{:indent$}{said}", ""),
                    at: index(1) + indent,
                    pending: None,
                });
            }
            // `[pos, level]`. Neovim counts in the text as it is.
            "cmdline_pos" => {
                if let Some(level) = self.level(number(1)) {
                    level.at = index(0);
                }
            }
            // `[c, shift, level]`
            "cmdline_special_char" => {
                if let Some(level) = self.level(number(2)) {
                    level.pending = Some(text(0).to_owned());
                }
            }
            // `[level, abort]`
            "cmdline_hide" => {
                if let Some(open) = self.open() {
                    open.levels.retain(|level| level.number < number(0));
                    if open.levels.is_empty() {
                        *self = State::Closed;
                    }
                }
            }
            "wildmenu_show" => self.offer(Source::Completion, args.first(), None),
            "wildmenu_select" => {
                let chosen = args.first().and_then(Value::as_u64);
                if let Some(Offer { chosen: at, .. }) =
                    self.open().and_then(|open| open.list.as_mut())
                {
                    *at = chosen.and_then(|at| usize::try_from(at).ok());
                }
            }
            "wildmenu_hide" => {
                if let Some(open) = self.open() {
                    open.list.take_if(|list| list.source == Source::Completion);
                }
            }
            MATCHES => {
                if let Some(open) = self.open() {
                    open.matches = Matches::read(args.first(), args.get(1));
                }
            }
            FILES => {
                if let Some(open) = self.open() {
                    open.offers_files = args.first().and_then(Value::as_bool) == Some(true);
                }
            }
            HISTORY => self.offer(Source::History, args.first(), args.get(1)),
            TYPES => {
                *self = match std::mem::take(self) {
                    State::Runs(open) => State::Waits(open),
                    other => other,
                }
            }
            COMMAND => *self = CommandLine::read(args).map_or(State::Closed, State::Told),
            _ => return name.starts_with("cmdline_"),
        }
        true
    }

    fn show(&mut self, level: Level) {
        // Neovim asks, and no mapping answers: `confirm()` says nothing to `editor.lua`.
        let asks = level.first.is_empty();
        let mut open = match std::mem::take(self) {
            State::Closed | State::Told(_) => (Open::default(), false),
            State::Runs(open) => (open, false),
            State::Waits(open) => (open, true),
        };
        open.0.levels.retain(|below| below.number < level.number);
        open.0.levels.push(level);
        *self = match open.1 || asks {
            true => State::Waits(open.0),
            false => State::Runs(open.0),
        };
    }

    fn open(&mut self) -> Option<&mut Open> {
        match self {
            State::Runs(open) | State::Waits(open) => Some(open),
            State::Closed | State::Told(_) => None,
        }
    }

    fn level(&mut self, number: u64) -> Option<&mut Level> {
        let levels = &mut self.open()?.levels;
        levels.iter_mut().find(|level| level.number == number)
    }

    fn offer(&mut self, source: Source, rows: Option<&Value>, chosen: Option<&Value>) {
        let Some(open) = self.open() else {
            return;
        };
        let rows = rows.and_then(Value::as_array).into_iter().flatten();
        let rows = rows.map(|row| visible(row.as_str().unwrap_or_default()));
        let chosen = chosen.and_then(Value::as_u64);
        open.list = Some(Offer {
            source,
            rows: rows.collect(),
            chosen: chosen.and_then(|at| usize::try_from(at).ok()),
        });
    }

    fn seen(&self) -> Option<CommandLine> {
        let open = match self {
            State::Waits(open) => open,
            State::Told(line) => return Some(line.clone()),
            State::Closed | State::Runs(_) => return None,
        };
        let (lowest, level) = (open.levels.first()?, open.levels.last()?);
        let kind = Kind::of(&level.first, &level.prompt, lowest.first == ":");
        let has_list = !matches!(kind, Kind::Expression { .. } | Kind::Question { .. });
        let is_search = matches!(kind, Kind::Search { .. });
        let before = &level.text[..level.text.floor_char_boundary(level.at)];
        Some(CommandLine {
            before: Vec::new(),
            kind,
            text: visible(&level.text),
            at: visible(before).len(),
            pending: level.pending.clone(),
            list: (open.list.as_ref().filter(|_| has_list)).map(|list| {
                let mut part = list.part();
                if part.source == Source::Completion && open.offers_files {
                    part.source = Source::Files;
                }
                part
            }),
            matches: open.matches.filter(|_| is_search),
        })
    }
}

impl Offer {
    fn part(&self) -> List {
        let all = self.rows.len();
        let chosen = self.chosen.filter(|at| *at < all);
        let before = chosen.map_or(0, |at| at.saturating_sub(MOST / 2));
        let before = before.min(all.saturating_sub(MOST));
        List {
            source: self.source,
            all,
            before,
            rows: self.rows[before..].iter().take(MOST).cloned().collect(),
            chosen,
        }
    }
}

impl Kind {
    fn of(first: &str, prompt: &str, in_command: bool) -> Kind {
        match first {
            ":" => Kind::Command,
            "/" => Kind::Search { back: false },
            "?" => Kind::Search { back: true },
            "=" => Kind::Expression { in_command },
            _ => Kind::Question {
                prompt: format!("{first}{prompt}"),
            },
        }
    }

    /// What stands before the text.
    pub fn sign(&self) -> &str {
        match self {
            Kind::Command => ":",
            Kind::Search { back: false } => "/",
            Kind::Search { back: true } => "?",
            Kind::Expression { .. } => "=",
            Kind::Question { prompt } => prompt,
        }
    }
}

/// Whether a character takes two cells. Near enough for a question: only its card is drawn from this.
fn is_wide(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{115f}' | '\u{2e80}'..='\u{a4cf}' | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}' | '\u{fe30}'..='\u{fe6f}' | '\u{ff00}'..='\u{ff60}'
        | '\u{1f300}'..='\u{1f64f}' | '\u{1f900}'..='\u{1f9ff}' | '\u{20000}'..='\u{3fffd}')
}

impl CommandLine {
    /// As Neovim would write it into rows of so many cells, each cell with its text, and the row and the column of
    /// the cursor.
    pub fn rows(&self, cols: usize) -> (Vec<Vec<String>>, (usize, usize)) {
        let cols = cols.max(2);
        let whole = self.whole();
        let cursor = whole.len() - self.text.len() + self.at;
        let (mut rows, mut at) = (vec![Vec::new()], None);
        for (byte, c) in whole.char_indices().chain([(whole.len(), ' ')]) {
            let width = 1 + usize::from(is_wide(c));
            if rows.last().is_some_and(|row| row.len() + width > cols) {
                rows.push(Vec::new());
            }
            let below = rows.len() - 1;
            if byte >= cursor && at.is_none() {
                at = Some((below, rows[below].len()));
            }
            match c {
                '\n' => rows.push(Vec::new()),
                _ => {
                    rows[below].push(c.to_string());
                    rows[below].extend((1..width).map(|_| String::new()));
                }
            }
        }
        (rows, at.unwrap_or_default())
    }

    /// All of it as one text, such as `:w`.
    pub fn whole(&self) -> String {
        let before: String = self.before.iter().map(|line| format!("{line}\n")).collect();
        format!("{before}{}{}", self.kind.sign(), self.text)
    }

    pub(crate) fn event(line: Option<&CommandLine>) -> Value {
        let Some(line) = line else {
            return event(COMMAND, vec![]);
        };
        let count = |n: usize| Value::from(n as u64);
        let maybe = |n: Option<usize>| n.map_or(Value::Nil, count);
        let (sign, prompt) = match &line.kind {
            Kind::Question { prompt } => ("", prompt.as_str()),
            kind => (kind.sign(), ""),
        };
        let list = line.list.as_ref().map_or(Value::Nil, |list| {
            Value::Array(vec![
                match list.source {
                    Source::Completion => "completion",
                    Source::Files => "files",
                    Source::History => "history",
                }
                .into(),
                count(list.all),
                count(list.before),
                maybe(list.chosen),
                Value::Array(list.rows.iter().map(|row| row.as_str().into()).collect()),
            ])
        });
        let args = vec![
            sign.into(),
            prompt.into(),
            (line.kind != Kind::Expression { in_command: false }).into(),
            line.text.as_str().into(),
            count(line.at),
            line.pending.as_deref().map_or(Value::Nil, Value::from),
            list,
            line.matches.map_or(Value::Nil, |n| n.count.into()),
            line.matches.is_some_and(|n| n.has_more).into(),
            Value::Array(
                line.before
                    .iter()
                    .map(|line| line.as_str().into())
                    .collect(),
            ),
        ];
        event(COMMAND, args)
    }

    fn read(args: &[Value]) -> Option<CommandLine> {
        let [sign, prompt, in_command, text, at, pending, list, more @ ..] = args else {
            return None;
        };
        let count = |value: &Value| usize::try_from(value.as_u64()?).ok();
        let text = text.as_str()?.to_owned();
        let list = list.as_array().and_then(|list| {
            let [source, all, before, chosen, rows, ..] = list.as_slice() else {
                return None;
            };
            let rows = rows.as_array()?.iter();
            Some(List {
                source: match source.as_str()? {
                    "history" => Source::History,
                    "files" => Source::Files,
                    _ => Source::Completion,
                },
                all: count(all)?,
                before: count(before)?,
                rows: rows
                    .filter_map(|row| row.as_str().map(str::to_owned))
                    .collect(),
                chosen: count(chosen),
            })
        });
        // From an older server, there are none.
        let before = more.get(2).and_then(Value::as_array).into_iter().flatten();
        let before = before.filter_map(Value::as_str);
        Some(CommandLine {
            kind: Kind::of(sign.as_str()?, prompt.as_str()?, in_command.as_bool()?),
            at: text.floor_char_boundary(count(at)?),
            text,
            pending: pending.as_str().map(str::to_owned),
            list,
            matches: Matches::read(more.first(), more.get(1)),
            before: before.map(str::to_owned).collect(),
        })
    }
}
