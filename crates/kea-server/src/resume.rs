//! Brings programs back whose worker is gone, such as after a restart of the computer.
//!
//! A program says itself how it goes on, by the Program Resume Protocol (OSC 7577):
//! <https://www.superlogical.com/rex/docs/build/program-resume>. Of each other one, the server knows how it was started.
//! Both are in a file that no client reads, because arguments can hold secrets.
//!
//! Only a server that starts brings programs back, and only when their worker is gone. So none runs twice.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use kea_protocol::state::{After, Content, Life, PaneId, ProjectId, Terminal, WorkerId};
use kea_protocol::text::Text;
use kea_protocol::worker::ProgramId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::time::sleep;

use crate::core::{Core, Phase};
use crate::environment::quoted;
use crate::file::{self, Saver};
use crate::messages::Caller;
use crate::pick::harmless;
use crate::{commands, conversations, restart, sys};

const NAME: &str = "resume.json";
/// What the token of each terminal is made from, so that the next server knows them too.
const KEY: &str = "resume-key";
/// The variable with the token, which proves that a report is from a program of the terminal.
pub const TOKEN: &str = "OSC7577_TOKEN";

/// Agents that come back by themselves when they said how. Anything else waits for the person.
const TRUSTED: [&str; 3] = ["claude", "codex", "pi"];

/// Where an agent keeps its conversations. `<folder>/*/<ID>.<ending>` is one, and what has no place in that file, such as
/// a long output or the work of a helper inside the agent, is in the folder `<ID>` beside it.
pub struct Keeps {
    pub agent: &'static str,
    /// Below the home of the person.
    pub folder: &'static str,
    pub ending: &'static str,
}

/// The agents whose conversations Kea can read.
pub const KEEPS: [Keeps; 1] = [Keeps {
    agent: "claude",
    folder: ".claude/projects",
    ending: "jsonl",
}];

/// How far the time of a report may be from the one at which it came, in seconds.
const WINDOW: u64 = 60;
/// Between two looks at what ended. An end that both see was no shutdown: that ends the server too.
const LOOK: Duration = Duration::from_secs(2);

/// So many agents start at once after a restart, and each has its place for so long.
const AT_ONCE: usize = 3;
const STARTS: Duration = Duration::from_secs(3);

/// Standard base64, with or without its padding.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// How a program can run again. A Neovim has no command here: its panes know their files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    command: Vec<Text>,
    /// `None`: the one of its pane.
    folder: Option<Text>,
    after: After,
    from: From,
    said: Vec<Said>,
    back: Back,
}

/// Who made the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum From {
    /// Whoever started the program.
    Start,
    /// The program before it said that it goes on with this, and this one said nothing yet.
    Report,
}

/// ```text
/// Itself -> Asked, when the worker went and the server stayed
/// Itself -> Next, when a server starts and its worker is gone
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Back {
    /// It ran when a server last looked. The next one brings it back when its worker is gone.
    Itself,
    /// It waits for its turn to come back. When the server ends before that, the next one does it.
    Next,
    /// Only when somebody asks for it.
    Asked,
}

/// What a process in the terminal said last.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Said {
    process: u32,
    /// It tells the process from a later one with the same number.
    started: u64,
    /// The process is the program of the pane, and nothing that a shell there started.
    leads: bool,
    /// Of the report, in seconds since 1970.
    time: u64,
    command: Vec<String>,
    folder: Option<Text>,
    /// Why there is no command: an option of the agent that is not known here.
    #[serde(default)]
    unknown: Option<String>,
}

/// What comes into a pane in the place of what is lost.
#[derive(Debug, Clone, PartialEq)]
pub struct Again {
    pub command: Vec<Text>,
    pub folder: Option<Text>,
    pub after: After,
    from: From,
}

impl Again {
    /// The agent and the ID of its conversation, as the program said it. `None`: it said none.
    pub fn conversation(&self) -> Option<(&str, &str)> {
        match self.from {
            From::Report => self.goes_on_with(),
            From::Start => None,
        }
    }

    /// The same, also when only who started the program said it.
    pub fn goes_on_with(&self) -> Option<(&str, &str)> {
        let word = |at: usize| match self.command.get(at)? {
            Text::Utf8(word) => Some(&word[..]),
            Text::Bytes(_) => None,
        };
        let agent = word(0)?;
        let before = match agent {
            "claude" => "--resume",
            "codex" => "resume",
            "pi" => "--session",
            _ => return None,
        };
        let at = (1..self.command.len()).find(|at| word(*at) == Some(before))?;
        Some((agent, word(at + 1).filter(|id| is_id(id))?))
    }

    /// The agent with this conversation, with its shell behind it.
    pub fn with(agent: &str, id: &str, folder: Option<Text>) -> Option<Again> {
        let words = match agent {
            "claude" => ["claude", "--resume", id],
            _ => return None,
        };
        Some(Again {
            command: words.map(|word| Text::Utf8(word.to_owned())).into(),
            folder,
            after: After::Shell,
            from: From::Report,
        })
    }

    /// The whole command for a person: each word as a shell takes it, with a sign for each character that a terminal
    /// would obey, or that turns or hides others.
    pub fn line(&self) -> String {
        let words = self.command.iter().map(|word| match word {
            Text::Utf8(word) => harmless(&quoted(word)),
            other => harmless(&quoted(&OsString::from(other.clone()).to_string_lossy())),
        });
        words.collect::<Vec<_>>().join(" ")
    }

    /// A small program in its place, that says why it did not start.
    fn says(&self, why: &str) -> Again {
        let line = self.line();
        let says = format!("This did not start again after a restart: {line}\n{why}");
        let script = r#"printf '%s\n' "$1"; exit 1"#;
        let command = ["/bin/sh", "-c", script, "sh", &says];
        Again {
            command: command.map(|word| Text::Utf8(word.to_owned())).into(),
            // The one of the pane can be gone.
            folder: Some(Text::Utf8("/".to_owned())),
            after: self.after,
            from: From::Start,
        }
    }
}

impl Kept {
    pub fn new(command: Vec<Text>, folder: Option<Text>, after: After) -> Kept {
        Kept {
            command,
            folder,
            after,
            from: From::Start,
            said: Vec::new(),
            back: Back::Itself,
        }
    }

    pub fn again(again: &Again) -> Kept {
        Kept {
            from: again.from,
            ..Kept::new(again.command.clone(), again.folder.clone(), again.after)
        }
    }

    /// And whether it may run with nobody asked. `is_shell`: a person types into the program of the pane.
    fn comes(&self, is_shell: bool) -> (Again, bool) {
        let is_trusted = |said: &Said| {
            (said.command.first()).is_some_and(|name| TRUSTED.contains(&name.as_str()))
        };
        // One that another one started began later, and that other one brings it back.
        let first = self.said.iter().filter(|said| !said.command.is_empty());
        let first = first.min_by_key(|said| said.started);
        if let Some(said) = first.filter(|said| said.leads || is_trusted(said)) {
            let again = Again {
                command: said.command.iter().cloned().map(Text::Utf8).collect(),
                folder: said.folder.clone(),
                after: match said.leads {
                    true => self.after,
                    false => After::Shell,
                },
                from: From::Report,
            };
            return (again, is_trusted(said));
        }
        let again = Again {
            command: self.command.clone(),
            folder: self.folder.clone(),
            after: self.after,
            from: self.from,
        };
        // Only a trusted report runs by itself, so what it began may do that again.
        let is_agent = self.from == From::Report
            && matches!(self.command.first(), Some(Text::Utf8(name)) if TRUSTED.contains(&&**name));
        (again, is_shell || is_agent)
    }
}

type All = BTreeMap<u64, Kept>;

pub struct Resumes {
    key: String,
    /// Never held together with the state of the server by whoever locks this one first.
    all: Mutex<(u64, All)>,
    saver: Saver<Vec<u8>>,
    /// Many agents that start at once can fill the memory.
    turns: Semaphore,
}

impl Resumes {
    /// A file that it cannot use is as none: then only the layout comes back.
    pub fn load(folder: &Path) -> io::Result<Resumes> {
        let key = match std::fs::read_to_string(folder.join(KEY)) {
            Ok(key) if key.len() == 64 => key,
            Ok(_) | Err(_) => {
                let key = file::random()? + &file::random()?;
                file::swap(folder, KEY, key.as_bytes())?;
                key
            }
        };
        let all = match std::fs::read(folder.join(NAME)) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|why| {
                // Whoever started the server can have closed this.
                let _ = writeln!(
                    io::stderr(),
                    "kea serve: cannot use {NAME}: {why}. The programs from before do not come back"
                );
                All::new()
            }),
            Err(_) => All::new(),
        };
        Ok(Resumes {
            key,
            all: Mutex::new((0, all)),
            saver: Saver::start(folder, NAME, 0, |bytes: &Vec<u8>| Cow::from(bytes))?,
            turns: Semaphore::new(AT_ONCE),
        })
    }

    /// The token of the terminal of a program. No program gets one from root: one with fewer rights would come back
    /// with those of root.
    pub fn token(&self, program: ProgramId) -> Option<String> {
        (sys::user() != 0).then(|| sha256(&[self.key.as_bytes(), b":", &program.0.to_be_bytes()]))
    }

    fn change<R>(&self, change: impl FnOnce(&mut All) -> R) -> R {
        let mut guard = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        let (revision, all) = &mut *guard;
        let before = all.clone();
        let result = change(all);
        if *all != before {
            *revision += 1;
            let bytes = serde_json::to_vec(all).expect("it has only string keys");
            // Under the lock, so that an older one never comes later.
            self.saver.save(*revision, bytes);
        }
        result
    }

    fn revision(&self) -> u64 {
        self.all.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    /// Whether everything until now is on disk or cannot be written.
    pub fn is_settled(&self) -> bool {
        let revision = self.revision();
        self.saver.progress.borrow().tried >= revision
    }

    /// Waits until it is so.
    pub async fn settled(&self) {
        self.saver.tried(self.revision()).await;
    }

    pub fn put(&self, ProgramId(program): ProgramId, kept: Kept) {
        self.change(|all| all.insert(program, kept));
    }

    fn asked(&self, ProgramId(program): ProgramId) {
        self.change(|all| {
            if let Some(kept) = all.get_mut(&program) {
                kept.back = Back::Asked;
            }
        });
    }

    fn get(&self, ProgramId(program): ProgramId) -> Option<Kept> {
        let guard = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        guard.1.get(&program).cloned()
    }

    /// What ran in this terminal, for somebody who asks for it.
    pub fn of(&self, terminal: &Terminal) -> Option<Again> {
        let kept = self.get(terminal.program)?;
        (!kept.command.is_empty()).then(|| kept.comes(terminal.interactive).0)
    }

    /// Whether what was in this terminal starts there again with nobody asked, after a restart.
    pub fn comes_back(&self, terminal: &Terminal) -> bool {
        self.get(terminal.program)
            .is_some_and(|kept| match kept.back {
                Back::Next => true,
                Back::Itself => terminal.state == Life::Lost && kept.comes(terminal.interactive).1,
                Back::Asked => false,
            })
    }

    /// The option that keeps the agent in this terminal from saying how it goes on.
    pub fn unknown(&self, terminal: &Terminal) -> Option<String> {
        let said = self.get(terminal.program)?.said;
        let first = said.into_iter().min_by_key(|said| said.started)?;
        first.unknown
    }

    /// A program wrote this report, which came at that time, in seconds since 1970. `leader`: the process of the pane.
    /// `is_shell`: a person types into it.
    fn hear(&self, program: ProgramId, (leader, is_shell): (u32, bool), body: &[u8], came: u64) {
        let Some(report) = self
            .token(program)
            .and_then(|token| Report::of(body, &token))
        else {
            return;
        };
        if came.abs_diff(report.time) > WINDOW {
            return;
        }
        // One that is gone, or in another terminal, has nothing to bring back.
        let owner = in_front(report.process, (leader, is_shell));
        let args = sys::args_of(report.process);
        if let (Some(_), Ok(Says::Command(command))) = (owner, &report.says)
            && !is_of(command, &args)
        {
            return;
        }
        self.change(|all| {
            let Some(kept) = all.get_mut(&program.0) else {
                return;
            };
            let is_it = |said: &Said| said.process == report.process;
            let is_newer = |said: &Said| {
                is_it(said)
                    && owner.is_some_and(|owner| owner.started == said.started)
                    && said.time > report.time
            };
            // The output is read again after a start of the server.
            if kept.said.iter().any(is_newer) {
                return;
            }
            kept.said.retain(|said| !is_it(said));
            let Some(owner) = owner else {
                return;
            };
            // It knows best, also when it says that there is nothing.
            kept.from = From::Start;
            if let Ok(Says::Command(command)) = report.says {
                let own = |name| sys::variable_of(report.process, name).unwrap_or_default();
                let (folders, home) = (own(kea_claude::PLUGINS), own("HOME"));
                let (command, unknown) = match agreed(command, &args, &folders, &home) {
                    Agreed::As(command) => (command, None),
                    Agreed::Unknown(option) => (Vec::new(), Some(option)),
                    Agreed::Not => return,
                };
                kept.said.push(Said {
                    process: report.process,
                    started: owner.started,
                    leads: report.process == leader,
                    time: report.time,
                    command,
                    unknown,
                    // Not the one of the report: with a folder come other settings, which can allow more.
                    folder: sys::folder_of(report.process).map(Into::into),
                });
            }
        });
    }

    /// Forgets what ended while this server lives. `before`: what the last look found so.
    fn look(&self, lives: &BTreeMap<ProgramId, Life>, before: &Over) -> Over {
        let mut over = Over::new();
        let mut is_over = |one: (u64, Option<u32>)| {
            over.insert(one);
            before.contains(&one)
        };
        self.change(|all| {
            all.retain(|program, kept| match lives.get(&ProgramId(*program)) {
                // Its pane is gone.
                None => !is_over((*program, None)),
                // The server before saw the end just before its own, so it was the shutdown.
                Some(Life::Ended(_)) if kept.back == Back::Next => true,
                Some(Life::Ended(_)) => !is_over((*program, None)),
                Some(Life::Lost) => {
                    if kept.back == Back::Itself && is_over((*program, None)) {
                        kept.back = Back::Asked;
                    }
                    true
                }
                Some(Life::Running { .. }) => {
                    kept.said.retain(|said| {
                        let now = sys::process(said.process);
                        now.is_some_and(|now| now.started == said.started)
                            || !is_over((*program, Some(said.process)))
                    });
                    true
                }
                Some(
                    Life::Starting | Life::Ending | Life::Restarting { .. } | Life::StartingAgain,
                ) => true,
            });
        });
        over
    }
}

/// Whether a report with this command can be from the process with these `args`. What runs in the terminal of an agent
/// can write one in its name, and must not take its place. Nor is another program an agent because it says so.
fn is_of(command: &[String], args: &[String]) -> bool {
    trusted(command) == trusted(args)
}

/// The agent that this command starts.
fn trusted(words: &[String]) -> Option<&'static str> {
    let name = words.first()?.rsplit('/').next()?;
    TRUSTED.into_iter().find(|trusted| *trusted == name)
}

/// The process, when it is the program of a terminal, or one that a shell there started itself. Nothing that an agent
/// started, such as a tool, speaks for it.
fn in_front(process: u32, (leader, is_shell): (u32, bool)) -> Option<sys::Process> {
    let is_here = sys::session_of(process) == Some(leader);
    sys::process(process)
        .filter(|found| is_here && (process == leader || is_shell && found.parent == leader))
}

/// The pane and the name of the agent that started the program which runs this command. A guard against mistakes: a tool
/// that becomes this program with `exec` looks the same as the link.
pub fn agent_that_calls(core: &Core) -> Option<(PaneId, &'static str)> {
    let chain = Caller::chain();
    // Not the second of the chain: when the parent is gone, that can be the leader of the session, so the agent.
    let process = sys::process(*chain.first()?)?.parent;
    let (pane, leader) = core.look(|model| {
        let of = |id: &u32| Some((model.pane_of_process(*id)?, *id));
        let (pane, leader) = chain.iter().find_map(of)?;
        let Content::Terminal(terminal) = &model.look(pane).ok()?.0.content else {
            return None;
        };
        Some((pane, (leader, terminal.interactive)))
    })?;
    in_front(process, leader)?;
    Some((pane, trusted(&sys::args_of(process))?))
}

/// Whether this can be the ID of a conversation. It is no option, and no way to another folder.
pub fn is_id(id: &str) -> bool {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    !id.starts_with('-') && (1..=100).contains(&id.len()) && id.chars().all(is_plain)
}

/// What comes of a command that was reported.
#[derive(Debug, PartialEq)]
enum Agreed {
    As(Vec<String>),
    /// The agent has this option, which is not known here.
    Unknown(String),
    /// It does not come back so.
    Not,
}

/// Whatever runs in a terminal can report. So of one that comes back by itself, a report only says with which conversation
/// it goes on. Its options are those among the `args` of the process, and one that is not known here can forbid
/// something, so with it nothing comes back. `folders` and `home`: the list of plugin folders and the home folder in the
/// environment of the process.
fn agreed(command: Vec<String>, args: &[String], folders: &str, home: &str) -> Agreed {
    let command = by_name(command);
    let words: Vec<_> = command.iter().map(String::as_str).collect();
    let options = match words[..] {
        ["claude"] => CLAUDE,
        ["claude", "--resume", id] if is_id(id) => CLAUDE,
        ["codex", "resume", id] | ["codex", "resume", id, "--no-daemon"] if is_id(id) => CODEX,
        ["pi", "--session", id] if is_id(id) => PI,
        ["claude" | "codex" | "pi", ..] => return Agreed::Not,
        _ => return Agreed::As(command),
    };
    // An empty word is what a program leaves that writes a title over its arguments.
    let Some((_, args)) = args.split_first() else {
        return Agreed::Not;
    };
    if args.iter().any(String::is_empty) {
        return Agreed::Not;
    }
    // Claude Code that starts itself again, such as after `/tui`, says the folders of the environment as options too.
    // The environment can have `~`, which the option has resolved. Paths are equal with and without a slash at the end.
    let resolved = |folder: &Path| match folder.strip_prefix("~") {
        Ok(rest) => Path::new(home).join(rest),
        Err(_) => folder.to_owned(),
    };
    let folders: Vec<_> = std::env::split_paths(folders)
        .map(|folder| resolved(&folder))
        .collect();
    let given = |folder: &str| folders.contains(&resolved(Path::new(folder)));
    match options.among(args, given) {
        Agreed::As(said_again) => Agreed::As([&command[..1], &said_again, &command[1..]].concat()),
        other => other,
    }
}

/// The options of an agent that are known here.
struct Options {
    /// With a value, and said again.
    with_value: &'static [&'static str],
    /// Alone, and said again.
    alone: &'static [&'static str],
    /// Not said again: the conversation has it, or the report. A value of it is as a first message.
    left_out: &'static [&'static str],
}

/// The option of Claude Code for one folder of a plugin.
const PLUGIN_DIR: &str = "--plugin-dir";

const CLAUDE: Options = Options {
    with_value: &[
        "--model",
        "--effort",
        "--permission-mode",
        "--agent",
        PLUGIN_DIR,
    ],
    alone: &[
        "--dangerously-skip-permissions",
        "--allow-dangerously-skip-permissions",
        "--chrome",
        "--no-chrome",
    ],
    left_out: &["--resume", "-r", "--continue", "-c", "--session-id"],
};
const CODEX: Options = Options {
    with_value: &[],
    alone: &[],
    left_out: &["--model", "-m", "--no-daemon"],
};
const PI: Options = Options {
    with_value: &[],
    alone: &[],
    left_out: &["--session", "--continue", "-c", "--resume", "-r", "--model"],
};

impl Options {
    /// Those to say again. A first message is left out: it must not be said twice. `given`: a plugin folder that the
    /// environment gives again, so it is left out too.
    fn among(&self, args: &[String], given: impl Fn(&str) -> bool) -> Agreed {
        let mut again = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next().filter(|arg| *arg != "--") {
            if !arg.starts_with('-') {
                continue;
            }
            let (name, joined) = match arg.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (arg.as_str(), None),
            };
            if self.with_value.contains(&name) {
                let next = match joined {
                    Some(_) => None,
                    None => match args.next() {
                        Some(next) => Some(next),
                        None => return Agreed::Not,
                    },
                };
                let value = joined.or(next.map(String::as_str));
                if name != PLUGIN_DIR || !value.is_some_and(&given) {
                    again.push(arg.clone());
                    again.extend(next.cloned());
                }
            } else if self.alone.contains(&name) {
                again.push(arg.clone());
            } else if !self.left_out.contains(&name) {
                // Without spaces: a first message can begin with `-`.
                let name = name.split_whitespace().next().unwrap_or_default();
                return Agreed::Unknown(name.to_owned());
            }
        }
        Agreed::As(again)
    }
}

/// Codex names itself with its whole path. An agent that is trusted runs as the person starts it, and never from a file
/// that a report names.
fn by_name(mut command: Vec<String>) -> Vec<String> {
    let name = command[0].rsplit('/').next();
    if let Some(name) = name.filter(|name| TRUSTED.contains(name)) {
        command[0] = name.to_owned();
    }
    command
}

/// Programs, and processes in them, that were over at a look.
type Over = BTreeSet<(u64, Option<u32>)>;

/// Until the server stops.
pub async fn look(core: Arc<Core>) {
    let mut over = Over::new();
    let mut had = conversations::look(&core);
    loop {
        tokio::select! {
            () = sleep(LOOK) => {}
            () = core.reaches(Phase::Stopping) => return,
        }
        over = core.resumes.look(&core.look(|model| model.lives()), &over);
        let has = conversations::look(&core);
        conversations::changed(&core, &had, &has).await;
        had = has;
    }
}

pub fn hear(core: &Core, worker: &WorkerId, program: ProgramId, body: &[u8], came: u64) {
    if let Some(process) = core.look(|model| model.process(worker, program)) {
        core.resumes.hear(program, process, body, came);
    }
}

/// For a server that starts: what ran in the projects whose worker is gone. `only`: in this one.
pub fn come_back(core: &Arc<Core>, only: Option<ProjectId>) {
    let returns = |program| {
        let kept = core.resumes.get(program);
        kept.filter(|kept| matches!(kept.back, Back::Itself | Back::Next))
    };
    let (mut terminals, neovims, others) = core.look(|model| model.without_worker(only));
    // Some came back, and the server before ended while these waited.
    let waits = |terminal: &Terminal| {
        let kept = core.resumes.get(terminal.program);
        kept.is_some_and(|kept| kept.back == Back::Next)
    };
    terminals.extend(others.into_iter().filter(|(_, terminal)| waits(terminal)));
    let mut agents = Vec::new();
    for (pane, terminal) in terminals {
        let Some(kept) = returns(terminal.program) else {
            continue;
        };
        let (again, is_trusted) = kept.comes(terminal.interactive);
        if !is_trusted {
            continue;
        }
        let back = Back::Next;
        core.resumes.put(terminal.program, Kept { back, ..kept });
        match again.from {
            From::Report => agents.push((pane, terminal.program, again)),
            From::Start => drop(tokio::spawn(bring(
                core.clone(),
                pane,
                terminal.program,
                again,
            ))),
        }
    }
    // The one that the person talked to last, then those that a tab shows, and then the hidden ones.
    core.look(|model| {
        agents.sort_by_key(|(pane, ..)| {
            (
                model.person.talked_to() != Some(*pane),
                model.is_shown(*pane).is_err(),
            )
        });
    });
    tokio::spawn(bring_agents(core.clone(), agents));
    for program in neovims {
        if returns(program).is_some()
            && core.learn(|model| model.opens_again(program)) == Some(true)
        {
            restart::goes_on(core, program);
        }
    }
}

/// A few at a time, in this order.
async fn bring_agents(core: Arc<Core>, agents: Vec<(PaneId, ProgramId, Again)>) {
    for (pane, program, again) in agents {
        let Ok(turn) = core.resumes.turns.acquire().await else {
            return;
        };
        turn.forget();
        let core = core.clone();
        tokio::spawn(async move {
            if bring(core.clone(), pane, program, again).await {
                sleep(STARTS).await;
            }
            core.resumes.turns.add_permits(1);
        });
    }
}

/// Whether it started.
async fn bring(core: Arc<Core>, pane: PaneId, program: ProgramId, again: Again) -> bool {
    // That it waits is on disk first: a server that ends in the middle leaves the rest to the next one.
    core.resumes.settled().await;
    // Somebody can have closed the pane, or started something there.
    let waits = || {
        let over = core.look(|model| model.over_in(pane));
        over.is_some_and(|(over, _)| over.program == program)
    };
    if !waits() {
        return false;
    }
    let Err(refusal) = commands::start_again_in(core.clone(), pane, again.clone()).await else {
        return true;
    };
    // The next server does it.
    if core.is_stopping() || !waits() {
        return false;
    }
    // Not again and again: the pane says why, and has a shell for the person.
    let folder = match &again.folder {
        Some(folder) => Some(folder.clone()),
        None => core.look(|model| Some(model.look(pane).ok()?.0.folder.clone())),
    };
    let folder = folder.map(|folder| PathBuf::from(OsString::from(folder)));
    let why = match folder.filter(|folder| !folder.is_dir()) {
        Some(folder) => format!("there is no folder {}", folder.display()),
        None => refusal.why,
    };
    let says = again.says(&why);
    if commands::start_again_in(core.clone(), pane, says)
        .await
        .is_err()
    {
        core.resumes.asked(program);
    }
    false
}

/// A report that proves itself. Adapted from Kea v1 (`crates/serve/src/resume.rs`, see `NOTICE.md`).
struct Report {
    process: u32,
    time: u64,
    /// An error: it breaks a rule. What the process said before does not count any more either.
    says: Result<Says, Broken>,
}

enum Says {
    Command(Vec<String>),
    Nothing,
}

struct Broken;

impl Report {
    /// `None`: any text can look like a report, so one without the right proof is nothing.
    fn of(body: &[u8], token: &str) -> Option<Report> {
        let (rest, mac) = body.split_at_checked(body.len().checked_sub(64)?)?;
        let rest = rest.strip_suffix(b":mac=")?;
        let hash = sha256(&[rest, b":", token.as_bytes()]);
        // Every byte is compared, so the time tells nothing about a wrong one.
        let differs = hash.bytes().zip(mac).fold(0, |d, (a, b)| d | (a ^ b));
        if differs != 0 {
            return None;
        }
        // What is not UTF-8 becomes a character that no value may have.
        let rest = String::from_utf8_lossy(rest);
        let pairs: Vec<_> = rest.split(':').map(|pair| pair.split_once('=')).collect();
        let first = |key| (pairs.iter().flatten()).find_map(|(k, v)| (*k == key).then_some(*v));
        Some(Report {
            process: number(first("pid")?)?,
            time: number(first("time")?)?,
            says: says(&pairs),
        })
    }
}

pub fn sha256(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part);
    }
    (hash.finalize().iter())
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `[1-9][0-9]*`, when `T` holds it.
fn number<T: std::str::FromStr>(value: &str) -> Option<T> {
    let digits = value.bytes().all(|b| b.is_ascii_digit());
    (digits && !value.starts_with('0')).then(|| value.parse().ok())?
}

fn says(pairs: &[Option<(&str, &str)>]) -> Result<Says, Broken> {
    const KNOWN: [&str; 6] = ["pid", "time", "argv", "cwd", "clear", "need"];
    let (mut argv, mut cwd, mut clear) = (None, None, false);
    let mut seen = Vec::new();
    for pair in pairs {
        let (key, value) = pair.ok_or(Broken)?;
        let is_valid = |b: u8| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b);
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_lowercase())
            || !value.bytes().all(is_valid)
            || seen.contains(&key)
        {
            return Err(Broken);
        }
        seen.push(key);
        match key {
            "argv" => argv = Some(value.split(',').map(text).collect::<Result<Vec<_>, _>>()?),
            "cwd" => cwd = Some(text(value)?),
            "clear" if value == "1" => clear = true,
            // Only at the end.
            "clear" | "mac" => return Err(Broken),
            "need"
                if !value
                    .split(',')
                    .all(|key| key == "mac" || KNOWN.contains(&key)) =>
            {
                return Err(Broken);
            }
            _ => {}
        }
    }
    if cwd.as_ref().is_some_and(|cwd| !cwd.starts_with('/')) {
        return Err(Broken);
    }
    match (argv, clear) {
        (Some(argv), false) => {
            let name = argv.first().ok_or(Broken)?;
            let is_bare = !name.is_empty() && !name.contains('/') && !name.starts_with('-');
            match is_bare || name.starts_with('/') {
                true => Ok(Says::Command(argv)),
                false => Err(Broken),
            }
        }
        (None, true) => Ok(Says::Nothing),
        _ => Err(Broken),
    }
}

/// The text of a base64 value, without control characters.
fn text(value: &str) -> Result<String, Broken> {
    // Padding may be missing, but not in part.
    if value.ends_with('=') && !value.len().is_multiple_of(4) {
        return Err(Broken);
    }
    let bytes = BASE64.decode(value).map_err(|_| Broken)?;
    let text = String::from_utf8(bytes).map_err(|_| Broken)?;
    match text.chars().any(char::is_control) {
        true => Err(Broken),
        false => Ok(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "dummy-token-replace-me";
    const NVIM: &str =
        "argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt";

    fn signed(body: &str) -> String {
        let mac = sha256(&[body.as_bytes(), b":", TOKEN.as_bytes()]);
        format!("{body}:mac={mac}")
    }

    #[test]
    fn the_examples_of_the_protocol_are_understood() {
        let command = |rest: &str| {
            let report = Report::of(
                format!("pid=74877:time=1795543200:{rest}").as_bytes(),
                TOKEN,
            );
            let report = report.unwrap();
            assert_eq!((report.process, report.time), (74877, 1_795_543_200));
            match report.says {
                Ok(Says::Command(command)) => Some(command.join(" ")),
                Ok(Says::Nothing) => None,
                Err(Broken) => panic!("{rest}"),
            }
        };
        let mac = "9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b";
        let nvim = "nvim -S /home/user/.local/state/nvim/sessions/8f2c1d.vim";
        assert_eq!(command(&format!("{NVIM}:mac={mac}")), Some(nvim.into()));
        let mac = "35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1";
        let lazygit = "argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==";
        assert_eq!(
            command(&format!("{lazygit}:mac={mac}")),
            Some("lazygit".into())
        );
        let mac = "c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93";
        assert_eq!(command(&format!("clear=1:mac={mac}")), None);
    }

    #[test]
    fn text_that_only_looks_like_a_report_is_none() {
        let good = signed("pid=5:time=9:clear=1");
        let (body, mac) = good.split_once(":mac=").unwrap();
        assert!(Report::of(good.as_bytes(), TOKEN).is_some());
        for forged in [
            body.to_owned(),
            format!("{body}:mac={}", "0".repeat(64)),
            format!("{body}:mac={}", mac.to_uppercase()),
            format!("mac={mac}:{body}"),
            format!("{good}:x=1"),
            signed("time=9:clear=1"),
            signed("pid=5:clear=1"),
            "?".to_owned(),
            String::new(),
        ] {
            assert!(Report::of(forged.as_bytes(), TOKEN).is_none(), "{forged}");
        }
        assert!(Report::of(good.as_bytes(), "another").is_none());
    }

    #[test]
    fn a_report_that_breaks_a_rule_says_nothing() {
        for body in [
            "argv=Li9ydW4uc2g=",              // ./run.sh
            "argv=LWM=",                      // -c
            "argv=",                          // no program
            "argv=bnZpbQ==:clear=1",          // both
            "x=1",                            // neither
            "argv=bnZpbQ==:cwd=cHJvamVjdA==", // project
            "argv=bnZpbQ==:need=later",       // a key to come
            "argv=bnZpbQ==:argv=bnZpbQ==",    // twice
            "argv=bnZpbQ=",                   // half its padding
            "argv=bnZpbQ==,YQpi",             // a new line
            "argv=bnZpbQ==,/w==",             // not UTF-8
            "argv=bnZpbQ==:oops",             // no pair
            "argv=bnZpbQ==:x=a b",            // no value
            "clear=2",
        ] {
            let report = Report::of(signed(&format!("pid=5:time=9:{body}")).as_bytes(), TOKEN);
            assert!(report.unwrap().says.is_err(), "{body}");
        }
    }

    #[test]
    fn a_report_gives_an_agent_no_message_and_no_rights() {
        let words = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let agreed = |report: &str, args: &str| {
            let (report, args) = (words(report), words(args));
            let command = is_of(&report, &args).then(|| agreed(report, &args, "/k:~/w/:~", "/h"));
            match command {
                Some(Agreed::As(command)) => command.join(" "),
                Some(Agreed::Unknown(option)) => format!("unknown {option}"),
                Some(Agreed::Not) | None => "nothing".to_owned(),
            }
        };
        let goes_on = "claude --resume 7";
        for (report, args, wanted) in [
            (goes_on, "/opt/claude Do it", goes_on),
            ("claude", "claude --model opus Do it", "claude --model opus"),
            (
                goes_on,
                "claude Do --model opus it --permission-mode=plan --resume 5",
                "claude --model opus --permission-mode=plan --resume 7",
            ),
            (
                goes_on,
                "claude --dangerously-skip-permissions -- --model x",
                "claude --dangerously-skip-permissions --resume 7",
            ),
            ("/opt/codex resume 8", "codex -m x Do", "codex resume 8"),
            (
                "codex resume 8 --no-daemon",
                "codex --no-daemon",
                "codex resume 8 --no-daemon",
            ),
            ("pi --session 9", "pi Do", "pi --session 9"),
            ("lazygit -p x", "lazygit", "lazygit -p x"),
            // A program that an agent runs, and one that is not the agent that it names.
            ("lazygit -p x", "/opt/claude", "nothing"),
            ("codex resume 8", "claude", "nothing"),
            ("claude", "lazygit", "nothing"),
            // What it forbids would get lost.
            (
                goes_on,
                "claude --disallowedTools Bash",
                "unknown --disallowedTools",
            ),
            (
                goes_on,
                "claude Do --disallowedTools=Bash",
                "unknown --disallowedTools",
            ),
            ("codex resume 8", "codex -s read-only", "unknown -s"),
            ("pi --session 9", "pi --no-tools", "unknown --no-tools"),
            // As Claude Code starts itself again: what the environment gives is left out.
            (
                goes_on,
                "/a/claude --resume 7 --plugin-dir /k/ --plugin-dir /own --plugin-dir=/h/w --plugin-dir /h --no-chrome",
                "claude --plugin-dir /own --no-chrome --resume 7",
            ),
            // Not the agent, or nobody knows its arguments.
            (goes_on, "-bash", "nothing"),
            (goes_on, "bash /opt/claude", "nothing"),
            ("pi --session 9", "pi  ", "nothing"),
            // More than a conversation.
            (
                "claude --dangerously-skip-permissions --resume 7",
                "claude",
                "nothing",
            ),
            ("claude --resume 7 Do", "claude", "nothing"),
            ("claude Do", "claude", "nothing"),
            ("/tmp/claude --resume --model", "claude", "nothing"),
            ("codex resume --yolo", "codex", "nothing"),
            ("pi Do", "pi", "nothing"),
        ] {
            assert_eq!(agreed(report, args), wanted, "{report}, of {args}");
        }
        // One that is gone.
        assert_eq!(super::agreed(words(goes_on), &[], "", ""), Agreed::Not);
    }

    #[test]
    fn the_command_that_a_person_sees_hides_nothing() {
        let line = |words: &[&str]| {
            let words = words.iter().map(|word| Text::Utf8((*word).to_owned()));
            let kept = Kept::new(words.collect(), None, After::Nothing);
            kept.comes(false).0.line()
        };
        assert_eq!(line(&["claude", "--resume", "7"]), "claude --resume 7");
        assert_eq!(line(&["rm", "a b", ""]), "rm 'a b' ''");
        assert_eq!(
            line(&["sh", "-c", "a\n\u{1b}[8mb"]),
            "sh -c 'a\u{fffd}\u{fffd}[8mb'"
        );
        assert_eq!(line(&["ls", "\u{202e}x\u{200b}"]), "ls '\u{fffd}x\u{fffd}'");
    }

    #[test]
    fn only_a_shell_and_a_trusted_report_come_back_by_themselves() {
        let words = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let texts = |line: &str| words(line).into_iter().map(Text::Utf8).collect::<Vec<_>>();
        let said = |line: &str, started, leads| Said {
            process: 1,
            started,
            leads,
            time: 0,
            command: words(line),
            folder: None,
            unknown: None,
        };
        let comes = |command: &str, is_shell, said: Vec<Said>| {
            let kept = Kept {
                said,
                ..Kept::new(texts(command), None, After::Nothing)
            };
            let (again, is_trusted) = kept.comes(is_shell);
            (again.command, again.after, is_trusted)
        };
        let none = After::Nothing;
        assert_eq!(comes("zsh", true, vec![]), (texts("zsh"), none, true));
        // Its first message would be said again.
        assert_eq!(
            comes("claude do", false, vec![]),
            (texts("claude do"), none, false)
        );
        let claude = said("claude --resume 7", 5, true);
        let goes_on = texts("claude --resume 7");
        // Of a file that somebody changed.
        let mut empty = said("x", 5, true);
        empty.command.clear();
        assert_eq!(comes("zsh", true, vec![empty]), (texts("zsh"), none, true));
        assert_eq!(
            comes("claude do", false, vec![claude]),
            (goes_on.clone(), none, true)
        );
        // The agent, and not what it started.
        let both = vec![
            said("codex resume 8", 6, false),
            said("claude --resume 7", 5, false),
        ];
        assert_eq!(comes("zsh", true, both), (goes_on, After::Shell, true));
        let other = |leads| vec![said("lazygit", 5, leads)];
        assert_eq!(
            comes("lazygit -x", false, other(true)),
            (texts("lazygit"), none, false)
        );
        assert_eq!(comes("zsh", true, other(false)), (texts("zsh"), none, true));
        let named = |line| by_name(words(line)).join(" ");
        assert_eq!(named("/opt/bin/codex resume 8"), "codex resume 8");
        assert_eq!(named("/opt/bin/lazygit"), "/opt/bin/lazygit");
    }
}
