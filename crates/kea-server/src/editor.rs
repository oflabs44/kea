//! The editor: one task for each Neovim that runs. The server is its only client, always with
//! `ext_multigrid`, and keeps its picture. `docs/architecture.md`, section 7, has the rules, and
//! `editor.lua` is what runs inside Neovim.
//!
//! Nothing here ends a Neovim that has unsaved text. A server that ends leaves only the connection,
//! and the next one finds the same Neovim by its socket.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kea_nvim::feed::{Feed, Mouse, Step, Took};
use kea_nvim::input::{Input, OfPage};
use kea_nvim::talk::{Answer, Level, Note, Question};
use kea_nvim::{Value, field, keys, screen};
use kea_protocol::client::{Colours, EditorRoom, Highlight, MOST_COPIED};
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    self, Asked, Direction, EditorView, Holds, InView, Life, PaneId, Reviews, Selected,
    SelectedText, Selection, Spot, Window, WorkerId,
};
use kea_protocol::text::{Environment, Text};
use kea_protocol::worker::ProgramId;
use tokio::net::UnixStream;
use tokio::sync::{Notify, OwnedMutexGuard, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

use crate::colours;
use crate::commands::Busy;
use crate::core::Core;
use crate::layers;
use crate::login::Login;
use crate::model::{Refusal, refuse};
use crate::notify;
use crate::nvim::{self, Closes, Nvim, Quit, Rows, Trouble, Viewed};
use crate::person;
use crate::pick::preview::{self, Code};
use crate::registry::Argument;
use crate::restart;
use crate::review;
use crate::streams::Stream;
use crate::watch::Follows;
use crate::{commands, comments};

const LUA: &str = include_str!("editor.lua");
/// What it gets after that.
const SERVERS: &str = include_str!("servers.lua");
/// The look of the list of a folder.
const FILES: &str = include_str!("files.lua");
/// A Markdown file as a page.
const PAGE: &str = include_str!("page.lua");
/// The finer colours that a person can get.
const FINER: &str = include_str!("colours.lua");
const COMMENTS: &str = include_str!("comments.lua");
const REVIEW: &str = include_str!("review.lua");
/// Whether the window is light.
const BACKGROUND: &str = include_str!("background.lua");
/// Kea's defaults, which run before the setup of the person.
const DEFAULTS: &str = concat!("lua ", include_str!("setup.lua"));

/// Neovim's own screen, which nobody sees, until a client says how large the area of its tab is: what
/// Neovim places on its whole screen stands over that. It must have room for one row of each window.
const HIDDEN: (u16, u16) = (240, 80);
/// The smallest one. On a smaller one, plugins such as fzf-lua fail to open their windows.
const LEAST: (u16, u16) = (40, 10);
/// The size of a window until somebody says another one, as for a terminal.
const FIRST: (u16, u16) = (80, 24);

/// The oldest Neovim that works: major and minor version.
const OLDEST: (u64, u64) = (0, 12);
/// The first one whose input buffer frees its room by itself, see [`Feed::free`].
const FREES: (u64, u64) = (0, 13);

/// How long the setup of the person waits for this server, in milliseconds. Without a wait it runs
/// with no window attached, and what it asks about the window is wrong. With no limit, a server that
/// dies just then would leave a Neovim that never starts.
const WAIT: &str = "lua vim.wait(10000, function() return #vim.api.nvim_list_uis() > 0 end, 5)";

/// How long Neovim may take to start with the setup of the person, and to open a file.
const START: Duration = Duration::from_secs(20);
/// How long an agent waits for what it reads. Neovim can be busy with something of the person.
const PATIENCE: Duration = Duration::from_secs(1);
/// The most bytes of one text that an agent gets. In JSON, a control character is up to 6.
const MOST_READ: u64 = 64 << 10;
/// How long a preview without colours waits for them. The first ones of a language take the longest.
const COLOURS: Duration = Duration::from_millis(500);

const BUSY: &str = "Neovim is busy now, and gave no answer yet. Try again in a moment";
const WAITS_FOR_PERSON: &str = "Neovim waits for a key of the person, such as the rest of a command or the \
                                answer to a question, so nothing was read. Do not press one for them. Try \
                                again in a moment";

/// How long it may take to end after it said that it does.
const QUIT: Duration = Duration::from_secs(5);
/// The pause when its input buffer is full. Each try interrupts it as it runs the keys it has, and
/// tries every 10 ms made it much slower.
const RETRY: Duration = Duration::from_millis(100);
/// The first pause before it connects again. Each later one is twice as long, up to the second.
const CONNECT: Duration = Duration::from_millis(5);
const MOST_PAUSE: Duration = Duration::from_millis(500);

// ---- Which Neovim ----

/// Finds the Neovim of the person, with the login environment and what somebody should tell them, or says for a person
/// what is there and what is needed. `folder`: some tools choose the version by the folder.
pub async fn find(
    login: &Arc<Login>,
    folder: &Path,
) -> Result<(Text, Environment, Vec<String>), Refusal> {
    let needed = format!("Kea needs Neovim {}.{} or newer", OLDEST.0, OLDEST.1);
    let look = |env: &Environment| on_path(env, "nvim").map(|found| (found, env.clone()));
    let ((found, env), notices) = match login.find("nvim", look).await {
        Ok(found) => found,
        Err(why) => return refuse(Reason::Command, format!("{why}. {needed}")),
    };
    let mut ask = tokio::process::Command::new(&found);
    ask.arg("--version").env_clear().stdin(Stdio::null());
    ask.envs((env.0.iter().cloned()).map(|(name, value)| {
        let os = OsString::from;
        (os(name), os(value))
    }));
    if folder.is_dir() {
        ask.current_dir(folder);
    }
    ask.kill_on_drop(true);
    let said = match timeout(Duration::from_secs(5), ask.output()).await {
        Ok(Ok(out)) => String::from_utf8_lossy(&out.stdout).into_owned(),
        Ok(Err(e)) => e.to_string(),
        Err(_) => "it does not answer".to_owned(),
    };
    let first = said.lines().next().unwrap_or("it says nothing").to_owned();
    match version_in(&first) {
        Some(version) if version >= OLDEST => Ok((found.into_os_string().into(), env, notices)),
        Some(_) => {
            let why = format!("{} is too old: {first}. {needed}", found.display());
            refuse(Reason::Command, why)
        }
        None => {
            let why = format!(
                "{} does not say its version: {first}. {needed}",
                found.display()
            );
            refuse(Reason::Command, why)
        }
    }
}

/// The program with this name on the PATH of an environment.
pub fn on_path(env: &Environment, name: &str) -> Option<PathBuf> {
    let mut all = env.0.iter().rev();
    let path = all.find(|(key, _)| matches!(key, Text::Utf8(key) if key == "PATH"));
    let path = OsString::from(path?.1.clone());
    let mut files = std::env::split_paths(&path).map(|folder| folder.join(name));
    files.find(|file| is_program(file))
}

fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let found = std::fs::metadata(file);
    found.is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
}

/// Of `NVIM v0.12.6` or `NVIM v0.14.0-dev-29+g43e4047e8d`.
fn version_in(line: &str) -> Option<(u64, u64)> {
    let mut numbers = line.strip_prefix("NVIM v")?.split('.');
    Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
}

/// What the worker starts it with. `in_project`: it is not the one for files outside of all projects.
pub fn arguments(socket: &Path, in_project: bool) -> Vec<Text> {
    let socket = socket.as_os_str().to_owned();
    let text = |text: &str| Text::Utf8(text.to_owned());
    vec![
        text("--headless"),
        text("--listen"),
        socket.into(),
        text("--cmd"),
        text(WAIT),
        text("--cmd"),
        Text::Utf8(format!("let g:kea_in_project = v:{in_project}")),
        text("--cmd"),
        // After the wait: a message from before a window attached makes Neovim abort then.
        text(DEFAULTS),
    ]
}

// ---- One Neovim without a server ----

/// Refuses when a Neovim that no pane shows would lose text with its end. `pid`: its process.
pub async fn can_end(socket: &Path, pid: Option<u32>) -> Result<(), Refusal> {
    let Ok(stream) = UnixStream::connect(socket).await else {
        // It has ended, or it is no Neovim.
        return Ok(());
    };
    let (nvim, _) = Nvim::over(stream);
    let asked = async {
        // It can be from a server with an older script. No window attaches, so it does no harm.
        let code = vec![LUA.into(), Value::Array(vec![0.into()])];
        nvim.ask("nvim_exec_lua", code).await?;
        nvim.lua("has_unsaved", vec![]).await
    };
    let kill = pid.map_or("end its process".to_owned(), |pid| format!("kill -9 {pid}"));
    match asked.await {
        Ok(Value::Boolean(false)) | Err(Trouble::Gone) => Ok(()),
        Ok(_) => {
            let why = format!(
                "a Neovim of this worker has text that is not saved, and no pane shows it. {}. To \
                 drop the text: {kill}",
                how_to_save(socket)
            );
            refuse(Reason::Unsaved, why)
        }
        Err(trouble) => {
            let why = format!(
                "a Neovim of this worker can have text that is not saved, and nobody can ask it. \
                 {}. To end it all the same: {kill}. Its swap file then has most of the text",
                refusal(trouble).why
            );
            refuse(Reason::NoAnswer, why)
        }
    }
}

/// For a Neovim that Kea does not reach any more. This attaches no window to it.
pub fn how_to_save(socket: &Path) -> String {
    format!(
        "To save it: nvim --server '{}' --remote-expr 'execute(\"wall\")'",
        socket.display()
    )
}

// ---- One Neovim ----

/// How far this server is with a Neovim.
#[derive(Clone)]
enum Stage {
    /// It does not listen yet, or the connection ended and nobody knows why yet.
    Connecting,
    /// Its setup runs. It can wait for a key there, for example after an error.
    SettingUp(Nvim),
    /// It had a server before, and cannot send its rows again until somebody ends a command: a
    /// half-typed one, or the window with the last ones (`q:`).
    Held(Nvim),
    Ready(Nvim),
}

/// What somebody types into a pane.
pub enum Typed {
    /// By the names that Kea has for keys.
    Keys(Vec<String>),
    /// As a paste. `enter`: Enter comes after it.
    Text {
        text: String,
        enter: bool,
    },
    Mouse(Mouse),
    /// To the question with this number.
    Answer {
        number: u64,
        answer: Said,
    },
    /// Show the last messages.
    Messages,
    /// Show the text of this buffer in the pane.
    Show(u64),
    /// The mouse rests on this cell, or left the word and its card.
    Hover(Option<(u16, u16)>),
    /// What the window says of a page, for this function of `page.lua`.
    Page(OfPage, Vec<Value>),
    /// Open the card with all that is wrong in the line of this row.
    Faults(u16),
    /// Do what the card with this number offers.
    Fix {
        card: u64,
        fix: usize,
    },
    /// Take this row of the menu, from 0, when it still has this text.
    Choose {
        nth: usize,
        text: String,
    },
    /// Restart all editors.
    Restart,
    /// Show this file in the pane, in Normal mode. What was there stays open in this Neovim, also with text that is
    /// not saved.
    File {
        file: Text,
        at: Option<At>,
    },
    /// The size of the pane and of its tab, of the client that uses it now.
    Room(EditorRoom),
}

/// An answer to a question.
pub enum Said {
    /// One of its choices, from 0. `None`: none of them.
    Choice(Option<usize>),
    /// The words of a choice, its key, or its number. Or the text that the question wants.
    Words(String),
}

impl Said {
    /// What Neovim gets for it.
    fn keys(&self, question: &Question) -> Result<String, Refusal> {
        let chosen = match (self, &question.answer) {
            (Said::Choice(chosen), _) => *chosen,
            (Said::Words(words), Answer::Text { .. }) => {
                // What the question wrote itself goes.
                let words = keys::typed(&words.replace(char::is_control, " "));
                return Ok(format!("<C-e><C-u>{words}<CR>"));
            }
            (Said::Words(words), Answer::Choice { choices, .. }) => {
                let words = words.trim().to_lowercase();
                let by_words = choices
                    .iter()
                    .position(|one| one.label.to_lowercase() == words);
                let by_key = || choices.iter().position(|one| one.key == words);
                let by_number = || {
                    let number = words.parse::<usize>().ok()?;
                    number.checked_sub(1).filter(|at| *at < choices.len())
                };
                let Some(chosen) = by_words.or_else(by_key).or_else(by_number) else {
                    let labels: Vec<_> = choices.iter().map(|one| &one.label[..]).collect();
                    let why = format!("that is no answer. It can be: {}", labels.join(" | "));
                    return refuse(Reason::InvalidParams, why);
                };
                Some(chosen)
            }
        };
        let Some(key) = question.keys(chosen) else {
            return refuse(Reason::InvalidParams, "the question has no such choice");
        };
        let enter = if chosen.is_some() && question.is_numbered() {
            "<CR>"
        } else {
            ""
        };
        Ok(format!("{}{enter}", key_of(&key)))
    }
}

/// A key by its name, or a number of several digits.
fn key_of(key: &str) -> String {
    match key.bytes().all(|b| b.is_ascii_digit()) {
        true => key.to_owned(),
        false => keys::named(key),
    }
}

struct Typing {
    pane: PaneId,
    typed: Typed,
    reply: Reply,
    since: Instant,
}

impl Typed {
    /// Whether its pane must have the keys. A wheel or a move of the mouse goes to the pane under it, and
    /// changes nothing else.
    fn needs_focus(&self) -> bool {
        match self {
            Typed::Keys(_)
            | Typed::Text { .. }
            | Typed::Answer { .. }
            | Typed::Messages
            | Typed::Show(_)
            | Typed::Faults(_)
            | Typed::Fix { .. }
            | Typed::Choose { .. }
            | Typed::Restart
            | Typed::File { .. } => true,
            Typed::Mouse(mouse) => mouse.action == "press",
            Typed::Hover(_) | Typed::Page(..) | Typed::Room(_) => false,
        }
    }

    /// Whether it can run a command that takes the person to another pane.
    fn can_move(&self) -> bool {
        match self {
            Typed::Keys(names) => !names.is_empty(),
            Typed::Text { enter, .. } => *enter,
            Typed::Mouse(mouse) => mouse.action == "press",
            Typed::Answer { .. } => true,
            Typed::Messages
            | Typed::Show(_)
            | Typed::Hover(_)
            | Typed::Page(..)
            | Typed::Faults(_)
            | Typed::Fix { .. }
            | Typed::Choose { .. }
            | Typed::Restart
            | Typed::File { .. }
            | Typed::Room(_) => false,
        }
    }
}

impl Typing {
    /// `None`: a command, such as one of an agent.
    fn typist(&self) -> Option<&Arc<Stream>> {
        match &self.reply {
            Reply::Stream(stream, _) => Some(stream),
            Reply::Answer(_) | Reply::Nobody => None,
        }
    }

    fn needs_focus(&self) -> bool {
        self.typed.needs_focus()
    }

    fn refuse(self, refusal: Refusal) {
        match self.reply {
            Reply::Answer(reply) => drop(reply.send(Err(refusal))),
            Reply::Stream(stream, bytes) => stream.passed(bytes, Some(refusal.reason)),
            Reply::Nobody => {}
        }
    }
}

/// The input that waits for its turn.
struct Queue {
    waiting: Mutex<Waiting>,
    more: Notify,
}

enum Waiting {
    Open(VecDeque<Typing>),
    /// Nothing takes it any more.
    Over,
}

impl Queue {
    fn push(&self, typing: Typing) {
        if let Waiting::Open(all) = &mut *lock(&self.waiting) {
            // Only the last size of a pane counts.
            if matches!(typing.typed, Typed::Room(_)) {
                all.retain(|old| old.pane != typing.pane || !matches!(old.typed, Typed::Room(_)));
            }
            all.push_back(typing);
        }
        self.more.notify_one();
    }

    fn put_back(&self, typing: Typing) {
        if let Waiting::Open(all) = &mut *lock(&self.waiting) {
            all.push_front(typing);
        }
    }

    /// The first one that is like this.
    fn take(&self, is_wanted: impl Fn(&Typing) -> bool) -> Option<Typing> {
        match &mut *lock(&self.waiting) {
            Waiting::Open(all) => {
                let at = all.iter().position(is_wanted)?;
                all.remove(at)
            }
            Waiting::Over => None,
        }
    }
}

/// Where the last keys went, and whose they were.
struct Last {
    pane: PaneId,
    typist: Option<Arc<Stream>>,
}

/// Who wants to know what became of an input.
enum Reply {
    Answer(oneshot::Sender<Result<(), Refusal>>),
    /// So many bytes of the input of a client.
    Stream(Arc<Stream>, usize),
    Nobody,
}

/// How long the keys of one may take before those of another come.
const SETTLE: Duration = Duration::from_millis(500);
/// How long input waits for somebody else to end a command in another pane.
const HELD: Duration = Duration::from_secs(5);

/// A window of Neovim, as text.
pub struct Picture {
    pub rows: Vec<String>,
    pub cols: usize,
    /// Row and column, from 0.
    pub cursor: Option<(u64, u64)>,
    /// What Neovim calls the mode, such as `normal`.
    pub mode: String,
    /// Neovim waits for a key and cannot draw now, so the picture can be an old one. It has what
    /// Neovim shows meanwhile, such as a question.
    pub waits: Option<Vec<String>>,
    /// Its file has text that is not saved.
    pub unsaved: bool,
    /// What somebody types after `:`, `/`, or `?` in it, or a question and its answer.
    pub command_line: Option<String>,
    /// What it asks the person.
    pub question: Option<Asked>,
    /// All that a client gets of it, when somebody asked for that.
    pub layers: Option<serde_json::Value>,
}

/// Some lines of a text as it is now.
pub struct Passage {
    pub holds: Holds,
    pub unsaved: bool,
    /// How many the whole text has.
    pub lines: u64,
    /// The last one that is in `text`.
    pub last: u64,
    pub text: String,
    /// It ends before the lines do that somebody asked for.
    pub cut: bool,
}

/// Which text to read.
pub enum Which<'a> {
    Pane(PaneId),
    /// By any of these names.
    File(&'a [Text]),
}

impl Unsaved {
    /// For `close` in `editor.lua`.
    fn into_args(self) -> [Value; 2] {
        let (how, about) = match self {
            Unsaved::Keep => return ["keep".into(), Value::Nil],
            Unsaved::Save(about) => ("save", about),
            Unsaved::Drop(about) => ("drop", about),
        };
        let about = match about {
            About::All => "all".into(),
            About::Shown => "shown".into(),
            About::Named(buffers) => Value::Array(buffers.into_iter().map(Value::from).collect()),
        };
        [how.into(), about]
    }
}

/// Why a file is not open.
pub enum NotOpen {
    /// Neovim has the request, or gets it when its setup is done. So the file can still open.
    Yet(Refusal),
    /// It does not open any more.
    Ever(Refusal),
}

/// What becomes of text that is not saved when its pane closes. When there is more than somebody spoke about, nothing
/// closes.
#[derive(Clone)]
pub enum Unsaved {
    /// The pane does not close.
    Keep,
    Save(About),
    Drop(About),
}

/// The text that somebody spoke about.
#[derive(Clone)]
pub enum About {
    /// Also what no window shows, as with `:qa!`.
    All,
    /// What the pane shows.
    Shown,
    /// The buffers that a question named.
    Named(Vec<u64>),
}

/// What closing the window of a pane did.
pub enum Closing {
    /// It is gone, or goes with its Neovim.
    Closed,
    /// It would lose text that is not saved.
    Unsaved,
    /// A program runs in it, in a terminal of Neovim's own.
    Runs,
}

#[derive(Clone)]
pub struct Editor {
    core: Arc<Core>,
    worker: WorkerId,
    program: ProgramId,
    stage: Arc<watch::Sender<Stage>>,
    queue: Arc<Queue>,
    /// The size that each pane must have.
    sizes: Arc<Mutex<BTreeMap<PaneId, (u16, u16)>>>,
    /// The size that Neovim's own screen must have.
    hidden: Arc<Mutex<(u16, u16)>>,
    /// Until its panes are open: where the one before it was.
    places: Arc<Mutex<Places>>,
    /// Whoever has it gives Neovim input, or lets it end. So no input goes to one that ends.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Neovim has one request for colours at a time, also after nobody waits for its answer any more.
    colours: Arc<tokio::sync::Mutex<()>>,
    /// A pane of the tab where the last command of a person about panes left them, until their next key.
    went: Arc<Mutex<Option<PaneId>>>,
}

/// A new pane that a person wants, with a window of an editor.
pub struct Opens {
    pub beside: PaneId,
    /// `None`: in a new tab.
    pub side: Option<Direction>,
    /// Empty: text without a file.
    pub file: Text,
    /// What `editor.lua` kept for the window, such as the text of the one that was split.
    pub shows: Option<u64>,
    /// When this pane is in the tab, it gets the keys, and none is opened: it shows the page of the help already.
    pub uses: Option<PaneId>,
}

pub fn opens(args: &[Value]) -> Option<Opens> {
    let [beside, side, file, shows, uses] = args else {
        return None;
    };
    Some(Opens {
        beside: PaneId(beside.as_u64()?),
        side: side.as_str().and_then(|side| Direction::read(side.into())),
        file: match file {
            Value::String(file) => OsString::from_vec(file.as_bytes().to_vec()).into(),
            _ => return None,
        },
        shows: shows.as_u64(),
        uses: uses.as_u64().map(PaneId),
    })
}

/// Where a Neovim was when it left, for the next one.
#[derive(Default)]
pub struct Places {
    /// What `winsaveview()` gave in each pane.
    views: Vec<(PaneId, Value)>,
    /// The pane that had the keys.
    current: Option<PaneId>,
}

/// What a Neovim leaves for the one that starts in its place.
pub struct Left {
    sizes: BTreeMap<PaneId, (u16, u16)>,
    hidden: (u16, u16),
    places: Places,
    /// What somebody types meanwhile is in it.
    queue: Arc<Queue>,
}

impl Default for Left {
    fn default() -> Left {
        let queue = Queue {
            waiting: Mutex::new(Waiting::Open(VecDeque::new())),
            more: Notify::new(),
        };
        Left {
            sizes: BTreeMap::new(),
            hidden: HIDDEN,
            places: Places::default(),
            queue: Arc::new(queue),
        }
    }
}

impl Left {
    pub fn takes_no_more(&self) {
        *lock(&self.queue.waiting) = Waiting::Over;
    }
}

/// Whether a Neovim can restart.
pub enum Restarts {
    /// Its panes open at these places again.
    Can(BTreeMap<PaneId, At>, Left),
    /// These buffers have text that would be lost, each with its file.
    Unsaved(Vec<(u64, String)>),
}

/// It ends its tasks when it is dropped, and never the Neovim.
pub struct Kept {
    pub editor: Editor,
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
        // Whoever waits for it looks again, and finds what became of it.
        self.editor.stage.send_replace(Stage::Connecting);
    }
}

/// Nothing when no window said it yet.
async fn tell_background(
    nvim: &Nvim,
    is_light: &mut watch::Receiver<Option<bool>>,
) -> Result<(), Trouble> {
    let is_light = *is_light.borrow_and_update();
    if let Some(is_light) = is_light {
        let code = vec![BACKGROUND.into(), Value::Array(vec![is_light.into()])];
        nvim.send("nvim_exec_lua", code).await?;
    }
    Ok(())
}

pub fn connect(core: Arc<Core>, worker: WorkerId, program: ProgramId, left: Left) -> Kept {
    let editor = Editor {
        core,
        worker,
        program,
        stage: Arc::new(watch::Sender::new(Stage::Connecting)),
        queue: left.queue,
        sizes: Arc::new(Mutex::new(left.sizes)),
        hidden: Arc::new(Mutex::new(left.hidden)),
        places: Arc::new(Mutex::new(left.places)),
        turn: Arc::default(),
        went: Arc::default(),
        colours: Arc::default(),
    };
    let tasks = [
        tokio::spawn(editor.clone().stay_connected()),
        tokio::spawn(editor.clone().type_all()),
    ];
    Kept { editor, tasks }
}

impl Editor {
    fn socket(&self) -> PathBuf {
        self.core.starter.neovim_socket(&self.worker, self.program)
    }

    async fn stay_connected(self) {
        let mut pause = CONNECT;
        loop {
            if let Ok(stream) = UnixStream::connect(self.socket()).await {
                // Its end is news from the worker, which then ends this task.
                let (nvim, quits) = Nvim::over(stream);
                tokio::select! {
                    _ = self.talk(nvim.clone()) => {}
                    () = nvim.watch_waits() => {}
                    () = nvim.give_notes() => {}
                    () = self.notifies(&nvim) => {}
                    () = self.close_for_person(&nvim, quits) => {}
                }
                nvim.give_up();
                drop(nvim);
                let was = self.stage.send_replace(Stage::Connecting);
                // One that always fails before that must not be asked all the time.
                if matches!(was, Stage::Ready(_)) {
                    pause = CONNECT;
                }
            }
            sleep(pause).await;
            pause = (pause * 2).min(MOST_PAUSE);
        }
    }

    async fn talk(&self, nvim: Nvim) -> Result<(), Trouble> {
        self.stage.send_replace(Stage::SettingUp(nvim.clone()));
        let info = nvim.send("nvim_get_api_info", vec![]).await?;
        let channel = (info.as_array().and_then(|info| info.first()?.as_u64())).unwrap_or(0);
        // `ext_hlstate`: with the meaning of each highlight, by which a theme colours it.
        // `ext_cmdline`, `ext_wildmenu`, `ext_messages`, `ext_popupmenu`: the command line, its completion, all that
        // Neovim says and asks, and the completion of a text, as data.
        let options = [
            "rgb",
            "ext_linegrid",
            "ext_multigrid",
            "ext_hlstate",
            "ext_cmdline",
            "ext_wildmenu",
            "ext_messages",
            "ext_popupmenu",
        ]
        .map(|name| (Value::from(name), Value::from(true)))
        .to_vec();
        let hidden = *lock(&self.hidden);
        nvim.asks_size(hidden);
        let screen = vec![hidden.0.into(), hidden.1.into(), Value::Map(options)];
        // Before the setup of the person, which waits for the screen.
        let mut is_light = self.core.is_light();
        tell_background(&nvim, &mut is_light).await?;
        // These wait as long as the setup of the person takes, or a question in it.
        nvim.send("nvim_ui_attach", screen).await?;
        let code = vec![LUA.into(), Value::Array(vec![channel.into()])];
        nvim.send("nvim_exec_lua", code).await?;
        for code in [SERVERS, FILES] {
            let code = vec![code.into(), Value::Array(vec![])];
            nvim.send("nvim_exec_lua", code).await?;
        }
        for code in [COMMENTS, PAGE, FINER, REVIEW] {
            let code = vec![code.into(), Value::Array(vec![channel.into()])];
            nvim.send("nvim_exec_lua", code).await?;
        }
        let mut said = nvim.said.clone();
        if said.wait_for(Option::is_some).await.is_err() {
            return Err(Trouble::Gone);
        }
        // A window can go meanwhile, such as the one with the last commands (`q:`). A new connection would
        // help too, but the clients would hear that Neovim has ended.
        let mut tries = 0;
        while let Err(trouble) = self.all_again(&nvim).await {
            tries += 1;
            if tries == 10 || !matches!(trouble, Trouble::Refused(_)) {
                return Err(trouble);
            }
            sleep(RETRY).await;
        }
        nvim.has_rows(Rows::Sent);
        for (pane, editor) in self.panes() {
            // After a restart, or from a server that died in the middle.
            if let Window::Opening { line, column } = editor.window {
                let own_folder = editor.root.is_none();
                let at = line.map(|line| (line, column.unwrap_or(1)));
                let _ = (self.show(&nvim, pane, editor.file, at, own_folder, None)).await;
            }
        }
        self.go_back(&nvim).await;
        self.learn(&nvim);
        self.stage.send_replace(Stage::Ready(nvim.clone()));
        // Somebody can have said it meanwhile.
        let _ = self.arrange(&nvim).await;
        let mut revisions = self.core.revisions();
        revisions.mark_changed();
        let mut comments = None;
        let mut reviews: Vec<((PaneId, Reviews), Follows)> = Vec::new();
        let mut moved = nvim.moved_comments();
        loop {
            tokio::select! {
                Ok(()) = revisions.changed() => {
                    let now = self.core.look(|model| model.comments_for(&self.worker));
                    if comments.as_ref() != Some(&now) {
                        nvim.tell("nvim_exec_lua", nvim::lua("comments", vec![comments::for_neovim(&now)]));
                        comments = Some(now);
                    }
                    let panes = self.panes().into_iter();
                    let now: Vec<_> = panes.filter_map(|(pane, own)| Some((pane, own.reviews?))).collect();
                    reviews.retain(|(old, _)| now.contains(old));
                    for new in now {
                        if reviews.iter().all(|(old, _)| *old != new) {
                            let (pane, own) = new.clone();
                            let follows = review::follow(self.core.clone(), nvim.clone(), pane, own);
                            reviews.push((new, Follows(tokio::spawn(follows))));
                        }
                    }
                }
                Ok(()) = moved.changed() => {
                    let moved = moved.borrow_and_update().clone();
                    self.core.learn(|model| model.comments_moved(&self.worker, &moved));
                }
                changed = said.changed() => {
                    if changed.is_err() {
                        return Err(Trouble::Gone);
                    }
                    self.learn(&nvim);
                    for shown in shown(&nvim) {
                        let _ = self.fit(&nvim, &shown).await;
                    }
                }
                Ok(()) = is_light.changed() => {
                    let _ = tell_background(&nvim, &mut is_light).await;
                }
            }
        }
    }

    /// The panes are open again after a restart. Each scrolls to where it was, and the same one gets the keys. What
    /// fails, such as in a file that is shorter now, leaves the pane at its line.
    async fn go_back(&self, nvim: &Nvim) {
        let Places { views, current } = std::mem::take(&mut *lock(&self.places));
        for (pane, view) in views {
            let _ = nvim.lua("go_back", vec![pane.0.into(), view]).await;
        }
        if let Some(pane) = current {
            let _ = nvim.lua("focus", vec![pane.0.into()]).await;
        }
    }

    /// A Neovim that had a server before sends this one all rows again.
    async fn all_again(&self, nvim: &Nvim) -> Result<(), Trouble> {
        let windows = shown(nvim);
        if windows.is_empty() {
            // Such as for the Enter after an error in the setup. Still a part of it: no file is open.
            while nvim.waits().await? {
                sleep(RETRY).await;
            }
            return Ok(());
        }
        // What this server does not know by itself.
        for shown in &windows {
            sizes(self).entry(shown.pane).or_insert(shown.size);
        }
        self.until_free(nvim, || nvim.lua("place_again", vec![]))
            .await?;
        for Shown { pane, window, .. } in &windows {
            let grid = grid_of(nvim, *window)?;
            // Somebody can have set another size meanwhile.
            let size = sizes(self).get(pane).copied().unwrap_or(FIRST);
            let calls = vec![
                call_lua("can_draw", *window),
                call_lua("visit", *window),
                call_lua("shrink", *window),
                call_size(grid, (1, 1)),
                call_lua("grow", *window),
                call_size(grid, size),
                call_lua("leave", *window),
            ];
            self.until_free(nvim, || all_at_once(nvim, calls.clone()))
                .await?;
        }
        Ok(())
    }

    /// Does it again until Neovim waits for no key: somebody can still press it.
    async fn until_free<R, F: Future<Output = Result<R, Trouble>>>(
        &self,
        nvim: &Nvim,
        ask: impl Fn() -> F,
    ) -> Result<R, Trouble> {
        loop {
            match ask().await {
                Err(Trouble::Waits) => {
                    nvim.has_rows(Rows::Held);
                    // Only the first time is news.
                    self.stage.send_if_modified(|stage| {
                        let is_new = !matches!(stage, Stage::Held(_));
                        if is_new {
                            *stage = Stage::Held(nvim.clone());
                        }
                        is_new
                    });
                    sleep(RETRY).await;
                }
                Err(Trouble::Silent) => sleep(RETRY).await,
                done => return done,
            }
        }
    }

    /// Whether it is of the project with this worker.
    pub fn is_of(&self, worker: &WorkerId) -> bool {
        self.worker == *worker
    }

    /// Its panes in the state.
    fn panes(&self) -> Vec<(PaneId, state::Editor)> {
        self.core
            .look(|model| model.editors(&self.worker, self.program))
    }

    /// The state gets what the windows show.
    fn learn(&self, nvim: &Nvim) {
        let shown = shown(nvim)
            .into_iter()
            .map(|shown| {
                let file = Some(shown.file).filter(|file| *file != Text::Utf8(String::new()));
                let person = person::Shown {
                    file,
                    is_help: shown.is_help,
                    review: shown.review,
                    cursor: shown.cursor,
                    selection: shown.selection,
                };
                (shown.pane, (person, shown.unsaved))
            })
            .collect();
        let (worker, program) = (&self.worker, self.program);
        (self.core).learn(|model| model.editors_show(worker, program, shown));
        let panes: Vec<_> = self.panes().into_iter().map(|(pane, _)| pane).collect();
        nvim.keep_only(&panes);
    }

    /// Waits until its setup is done, or it waits for a key there.
    async fn ready(&self) -> Result<Nvim, Refusal> {
        let ready = async {
            let mut stage = self.stage.subscribe();
            loop {
                let now = stage.borrow_and_update().clone();
                match now {
                    Stage::Ready(nvim) => return Ok(nvim),
                    Stage::SettingUp(nvim) if nvim.asks().await == Ok(true) => {
                        return refused(Trouble::Waits);
                    }
                    // A key can just have ended the command, and the next try sees it.
                    Stage::Held(_) => {
                        if timeout(RETRY * 3, stage.changed()).await.is_err() {
                            return refused(Trouble::Waits);
                        }
                        continue;
                    }
                    Stage::Connecting | Stage::SettingUp(_) => {}
                }
                if self.panes().iter().all(|(_, pane)| {
                    !matches!(pane.state, Life::Running { .. } | Life::Restarting { .. })
                }) {
                    return refused(Trouble::Gone);
                }
                let _ = timeout(RETRY, stage.changed()).await;
            }
        };
        match timeout(START, ready).await {
            Ok(ready) => ready,
            Err(_) => refused(Trouble::Silent),
        }
    }

    /// Opens the file of a new pane. Gives what a person should know.
    pub async fn open(
        &self,
        pane: PaneId,
        file: Text,
        at: Option<At>,
        own_folder: bool,
        shows: Option<u64>,
    ) -> Result<Vec<String>, NotOpen> {
        let nvim = self.ready().await.map_err(|refusal| match refusal.reason {
            Reason::NoAnswer => NotOpen::Yet(refusal),
            _ => NotOpen::Ever(refusal),
        })?;
        (nvim.is_free().await.or_else(refused)).map_err(NotOpen::Ever)?;
        let swap =
            (self.show(&nvim, pane, file, at, own_folder, shows).await).map_err(|trouble| {
                let can_still = matches!(trouble, Trouble::Waits | Trouble::Silent);
                let refusal = refusal(trouble);
                match can_still {
                    true => NotOpen::Yet(refusal),
                    false => NotOpen::Ever(refusal),
                }
            })?;
        self.learn(&nvim);
        Ok(swap
            .map(|swap| {
                format!(
                    "another Neovim has this file open, or ended before it saved it: there is the \
                     swap file {swap}. To see what was not saved, press ':recover' and Enter in \
                     the pane"
                )
            })
            .into_iter()
            .collect())
    }

    /// The caller has looked whether Neovim is free.
    async fn show(
        &self,
        nvim: &Nvim,
        pane: PaneId,
        file: Text,
        at: Option<At>,
        own_folder: bool,
        shows: Option<u64>,
    ) -> Result<Option<String>, Trouble> {
        let args = vec![
            pane.0.into(),
            path(file),
            line_of(at),
            own_folder.into(),
            column_of(at),
            shows.map_or(Value::Nil, Value::from),
        ];
        let open = nvim::lua("open", args);
        let swap = match nvim.ask_now("nvim_exec_lua", open.clone()).await {
            // The area of a tab can be too small for the windows of all tabs. The next key makes the
            // screen small again, and Neovim then keeps it as large as its windows need.
            Err(Trouble::Refused(why)) if why.contains("E36:") && nvim.asks_size(HIDDEN) => {
                resize_screen(nvim, HIDDEN).await?;
                nvim.ask_now("nvim_exec_lua", open).await?
            }
            opened => opened?,
        };
        if let Some(shown) = shown(nvim).iter().find(|shown| shown.pane == pane) {
            // The file is open. A capture gives the window its size too.
            let _ = self.fit(nvim, shown).await;
        }
        Ok(swap.as_str().map(str::to_owned))
    }

    /// Gives the grid of a window the size of its pane. Neovim says a grid's number only when it
    /// draws the window.
    async fn fit(&self, nvim: &Nvim, shown: &Shown) -> Result<(), Trouble> {
        let wanted = sizes(self).get(&shown.pane).copied().unwrap_or(FIRST);
        if nvim.screen(|screen| size_of(screen, shown.window)) == Some(wanted) {
            return Ok(());
        }
        nvim.lua("draw", vec![shown.pane.0.into()]).await?;
        resize(nvim, shown.window, wanted).await
    }

    /// Neovim's own screen gets the size that the client wants which used it last.
    async fn arrange(&self, nvim: &Nvim) -> Result<(), Trouble> {
        let wanted = *lock(&self.hidden);
        if !nvim.asks_size(wanted) {
            return Ok(());
        }
        if nvim.waits().await != Ok(false) {
            // It does this as soon as it has its key or is not busy, and answers only then.
            let size = vec![wanted.0.into(), wanted.1.into()];
            nvim.tell("nvim_ui_try_resize", size);
            return Ok(());
        }
        resize_screen(nvim, wanted).await
    }

    pub async fn set_size(&self, pane: PaneId, size: (u16, u16)) -> Result<(), Refusal> {
        sizes(self).insert(pane, size);
        let nvim = self.ready().await?;
        match shown(&nvim).iter().find(|shown| shown.pane == pane) {
            Some(shown) => self.fit(&nvim, shown).await.or_else(refused),
            None => refused(Trouble::Gone),
        }
    }

    // ---- Reading ----

    /// `layers`: also all that a client gets.
    pub async fn capture(&self, pane: PaneId, layers: bool) -> Result<Picture, Refusal> {
        let layers = |nvim: &Nvim, waits: bool| {
            let picture = || nvim.picture(pane, waits).ok();
            let client = layers.then(picture).flatten();
            client.map(|client| layers::read(client.screen()))
        };
        let nvim = match self.ready().await {
            Ok(nvim) => nvim,
            Err(refusal) => {
                // Its setup asks something. Then there is no window yet, but the question.
                let (Stage::SettingUp(nvim) | Stage::Held(nvim)) = self.stage.borrow().clone()
                else {
                    return Err(refusal);
                };
                let (command_line, question) = (nvim.command_line(pane), nvim.asked(pane));
                return Ok(nvim.screen(|screen| Picture {
                    rows: Vec::new(),
                    cols: 0,
                    cursor: None,
                    mode: screen.mode().to_owned(),
                    waits: Some(screen.messages()),
                    unsaved: false,
                    command_line,
                    question,
                    layers: None,
                }))
                .map(|picture| Picture {
                    layers: layers(&nvim, true),
                    ..picture
                });
            }
        };
        let drawn = match self.draw(&nvim, pane).await {
            Ok(drawn) => Some(drawn),
            Err(Trouble::Waits) => None,
            Err(trouble) => return refused(trouble),
        };
        let window = match &drawn {
            Some((window, _)) => Some(*window),
            None => (shown(&nvim).iter())
                .find(|shown| shown.pane == pane)
                .map(|shown| shown.window),
        };
        let unsaved = (shown(&nvim).iter()).any(|shown| shown.pane == pane && shown.unsaved);
        let (command_line, question) = (nvim.command_line(pane), nvim.asked(pane));
        let picture = nvim.screen(|screen| {
            let (id, grid) = screen.grid_of(window?)?;
            let at = screen.cursor();
            let old = || (at.grid == id).then_some((at.row as u64, at.col as u64));
            Some(Picture {
                rows: grid.text(),
                cols: grid.cols(),
                cursor: drawn.map_or_else(old, |(_, cursor)| Some(cursor)),
                mode: screen.mode().to_owned(),
                waits: drawn.is_none().then(|| screen.messages()),
                unsaved,
                command_line,
                question,
                layers: None,
            })
        });
        match picture {
            Some(picture) => Ok(Picture {
                layers: layers(&nvim, picture.waits.is_some()),
                ..picture
            }),
            None => refuse(Reason::NoScreen, "Neovim did not draw this pane yet"),
        }
    }

    /// Lets Neovim draw a pane now, at its size. Gives its window and the place of its cursor.
    async fn draw(&self, nvim: &Nvim, pane: PaneId) -> Result<(u64, (u64, u64)), Trouble> {
        let wanted = sizes(self).get(&pane).copied().unwrap_or(FIRST);
        // Once more when its size was not right.
        for _ in 0..2 {
            let drawn = nvim.lua("draw", vec![pane.0.into()]).await?;
            let number = |i: usize| drawn.as_array().and_then(|all| all.get(i)?.as_u64());
            let [window, row, col] = [0, 1, 2].map(|i| number(i).unwrap_or(0));
            if nvim.screen(|screen| size_of(screen, window)) == Some(wanted) {
                return Ok((window, (row, col)));
            }
            resize(nvim, window, wanted).await?;
        }
        Err(Trouble::Refused(
            "the window does not take its size".to_owned(),
        ))
    }

    /// What the person sees in a pane.
    pub async fn see(&self, pane: PaneId) -> Result<EditorView, Refusal> {
        let args = vec![pane.0.into(), MOST_READ.into()];
        let seen = self.asks_only("see", args).await?;
        let editor = self.panes().into_iter().find(|(id, _)| *id == pane);
        let folder = editor.and_then(|(_, editor)| editor.root);
        let nvim = self.connected();
        let command_line = nvim.as_ref().and_then(|nvim| nvim.command_line(pane));
        let question = nvim.as_ref().and_then(|nvim| nvim.asked(pane));
        let view = view(pane, folder, &seen).map(|view| EditorView {
            command_line,
            question,
            ..view
        });
        view.map_or_else(makes_no_sense, Ok)
    }

    /// Shows a Markdown file as a page, or its source. `None`: the other one of the two.
    pub async fn turn_page(&self, pane: PaneId, on: Option<bool>) -> Result<bool, Refusal> {
        let on = on.map_or(Value::Nil, Value::from);
        let is_on = self.asks_only("turn_page", vec![pane.0.into(), on]).await?;
        is_on.as_bool().map_or_else(makes_no_sense, Ok)
    }

    /// Asks the person whether they want the finer colours for the file of the pane, or gets them. Else it says why not.
    /// `buffer`: for another file than that.
    pub async fn ask_colours(
        &self,
        pane: PaneId,
        buffer: Option<u64>,
        gets: bool,
    ) -> Result<(), Refusal> {
        let buffer = buffer.map_or(Value::Nil, Value::from);
        let args = vec![pane.0.into(), buffer, gets.into()];
        let why = self.asks_only("colours_ask", args).await?;
        text(&why).map_or(Ok(()), |why| refuse(Reason::Command, why))
    }

    /// The hints in the code of this Neovim. `None`: the other one of on and off.
    pub async fn turn_hints(&self, on: Option<bool>) -> Result<bool, Refusal> {
        let on = on.map_or(Value::Nil, Value::from);
        let is_on = self.asks_only("turn_hints", vec![on]).await?;
        is_on.as_bool().map_or_else(makes_no_sense, Ok)
    }

    /// Takes the notes of this Neovim that stay into the list of the server. It never ends.
    async fn notifies(&self, nvim: &Nvim) {
        let mut before: Vec<(Note, PaneId)> = Vec::new();
        loop {
            nvim.said_more().await;
            let own = self.panes();
            let now: Vec<_> = nvim.screen(|screen| {
                let notes = screen.last_notes().filter(|(_, note)| {
                    note.offer.is_some() || matches!(note.level, Level::Warning | Level::Error)
                });
                let first = own.first().map(|(pane, _)| *pane);
                let notes = notes
                    .filter_map(|(pane, note)| Some((note.clone(), pane.map(PaneId).or(first)?)));
                notes.collect()
            });
            // Most of what it says is no note.
            if !now
                .iter()
                .map(|(note, _)| note)
                .eq(before.iter().map(|(note, _)| note))
            {
                self.core
                    .learn(|model| notify::hear(model, self.program, &before, &now));
                before = now;
            }
        }
    }

    /// The list of `:messages`.
    pub async fn messages(&self) -> Result<String, Refusal> {
        let said = self
            .asks_only("all_messages", vec![MOST_READ.into()])
            .await?;
        text(&said).map_or_else(makes_no_sense, Ok)
    }

    /// `None`: this Neovim did not load the file. The lines count from 1.
    pub async fn read(
        &self,
        which: Which<'_>,
        first: u64,
        last: Option<u64>,
    ) -> Result<Option<Passage>, Refusal> {
        let (pane, names) = match which {
            Which::Pane(pane) => (Value::from(pane.0), Vec::new()),
            Which::File(names) => (Value::Nil, names.iter().cloned().map(path).collect()),
        };
        let last = last.map_or(Value::Nil, Value::from);
        let args = vec![
            pane,
            Value::Array(names),
            first.into(),
            last,
            MOST_READ.into(),
        ];
        match self.asks_only("read", args).await? {
            Value::Nil => Ok(None),
            read => passage(&read).map_or_else(makes_no_sense, |read| Ok(Some(read))),
        }
    }

    /// Asks `editor.lua` for something that moves and changes nothing. The person can be in the middle of
    /// something, and an agent must not end that to read.
    pub async fn asks_only(&self, name: &str, args: Vec<Value>) -> Result<Value, Refusal> {
        let asked = async {
            let nvim = self.ready().await?;
            // At a question, Neovim still does requests. An agent can read while the person thinks about it.
            let asked = match nvim.question() {
                Some(_) => nvim.ask_now("nvim_exec_lua", nvim::lua(name, args)).await,
                None => nvim.lua(name, args).await,
            };
            asked.or_else(refused)
        };
        match timeout(PATIENCE, asked).await {
            // It can also be silent, but that takes longer than this waits.
            Ok(Err(refusal)) if refusal.reason == Reason::NoAnswer => {
                refuse(Reason::NoAnswer, WAITS_FOR_PERSON)
            }
            Ok(answer) => answer,
            Err(_) => refuse(Reason::NoAnswer, BUSY),
        }
    }

    /// What the login shell said only after this Neovim began. It waits until Neovim is ready, or has ended.
    pub async fn gets_environment(&self, news: Vec<(Text, Option<Text>, Text)>) {
        let news = news.into_iter().map(|(name, old, new)| {
            let old = old.map_or(Value::Nil, path);
            Value::Array(vec![path(name), old, path(new)])
        });
        let args = vec![Value::Array(news.collect())];
        loop {
            match self.ready().await {
                Ok(nvim) => {
                    return nvim.tell("nvim_exec_lua", nvim::lua("environment_there", args));
                }
                Err(refusal) if refusal.reason == Reason::Ended => return,
                // Its setup can wait for a person.
                Err(_) => sleep(QUIT).await,
            }
        }
    }

    /// Something that needs no answer, when Neovim is there.
    pub fn tells(&self, name: &str, args: Vec<Value>) {
        if let Some(nvim) = self.connected() {
            nvim.tell("nvim_exec_lua", nvim::lua(name, args));
        }
    }

    /// The colours of some lines that no window has. `None`: there are none now. A person looks at the lines without
    /// them meanwhile, so nothing here waits for a Neovim that does something else.
    pub async fn colours(&self, file: Text, code: Code) -> Option<Colours> {
        let Stage::Ready(nvim) = self.stage.borrow().clone() else {
            return None;
        };
        let args = vec![
            path(file),
            code.text.as_str().into(),
            code.first.into(),
            code.lines().count().into(),
        ];
        let answer = async {
            let turn = self.colours.clone().lock_owned().await;
            let asked = tokio::spawn(async move {
                let _turn = turn;
                if nvim.question().is_some() {
                    return Err(Trouble::Waits);
                }
                nvim.is_free().await?;
                nvim.send("nvim_exec_lua", nvim::lua("colours", args)).await
            });
            asked.await.ok()?.ok()
        };
        colours(&timeout(COLOURS, answer).await.ok()??, &code)
    }

    // ---- Closing ----

    /// Closes the window of a pane, by the one rule: nothing that is not saved goes, unless somebody said so.
    /// Neovim looks and closes in one step, so no key comes between.
    pub async fn close(&self, pane: PaneId, unsaved: Unsaved) -> Result<Closing, Refusal> {
        let nvim = self.ready().await?;
        let [how, about] = unsaved.into_args();
        let said = nvim
            .lua("close", vec![pane.0.into(), how, about])
            .await
            .or_else(refused)?;
        if let Some(more) = said.as_array() {
            let more: Vec<_> = more.iter().filter_map(text).collect();
            return refuse(Reason::Unsaved, more_unsaved(&more));
        }
        match said.as_str() {
            Some("closed") => {
                self.learn(&nvim);
                // One that never opened has no window that could go.
                self.core.learn(|model| drop(model.remove(pane)));
                Ok(Closing::Closed)
            }
            // Its end takes the pane along. When Neovim changes its mind, the pane is still there.
            Some("quits") => {
                let gone = self.core.until(|model| model.look(pane).is_err());
                match timeout(QUIT, gone).await {
                    Ok(()) => Ok(Closing::Closed),
                    Err(_) => Ok(Closing::Runs),
                }
            }
            Some("unsaved") => Ok(Closing::Unsaved),
            Some("runs") => Ok(Closing::Runs),
            _ => makes_no_sense(),
        }
    }

    /// The text that is lost when these panes close: its buffer and its file.
    pub async fn unsaved(&self, panes: &[PaneId]) -> Result<Vec<(u64, String)>, Refusal> {
        let nvim = self.ready().await?;
        let ids = panes.iter().map(|pane| pane.0.into()).collect();
        let said = nvim.lua("unsaved", vec![Value::Array(ids)]).await;
        let said = said.or_else(refused)?;
        texts_of(&said).map_or_else(makes_no_sense, Ok)
    }

    // ---- Restarting ----

    /// Whether it can restart now, and where its panes are.
    pub async fn restarts(&self) -> Result<Restarts, Refusal> {
        let nvim = self.free().await?;
        let said = nvim.lua("restarts", vec![]).await.or_else(refused)?;
        match said.as_array().map(Vec::as_slice) {
            Some([kind, texts]) if kind.as_str() == Some("unsaved") => {
                texts_of(texts).map_or_else(makes_no_sense, |texts| Ok(Restarts::Unsaved(texts)))
            }
            Some([kind, panes, current]) if kind.as_str() == Some("can") => {
                let mut at = BTreeMap::new();
                let mut views = Vec::new();
                for pane in panes.as_array().into_iter().flatten() {
                    if let Some([pane, line, column, view]) = pane.as_array().map(Vec::as_slice)
                        && let (Some(pane), Some(line), Some(column)) =
                            (pane.as_u64(), line.as_u64(), column.as_u64())
                    {
                        at.insert(PaneId(pane), (line, column));
                        views.push((PaneId(pane), view.clone()));
                    }
                }
                let left = Left {
                    sizes: sizes(self).clone(),
                    hidden: *lock(&self.hidden),
                    places: Places {
                        views,
                        current: current.as_u64().map(PaneId),
                    },
                    queue: self.queue.clone(),
                };
                Ok(Restarts::Can(at, left))
            }
            _ => makes_no_sense(),
        }
    }

    /// Nobody is in the middle of a command or a question.
    async fn free(&self) -> Result<Nvim, Refusal> {
        let nvim = self.ready().await?;
        nvim.is_free().await.or_else(refused)?;
        Ok(nvim)
    }

    /// Writes the text in these buffers.
    pub async fn save(&self, buffers: Vec<u64>) -> Result<(), Refusal> {
        let nvim = self.free().await?;
        let buffers = buffers.into_iter().map(Value::from).collect();
        let saved = nvim.lua("save", vec![Value::Array(buffers)]).await;
        saved.map(drop).or_else(refused)
    }

    /// Lets it end by itself. It looks once more, and nothing comes between that and its end. After an error it stays. One
    /// that has begun to end and hangs is for the caller to kill: nothing is lost with it. While the caller keeps what
    /// this gives, input waits for the next one.
    pub async fn leave(&self) -> Result<OwnedMutexGuard<()>, Refusal> {
        let turn = self.turn.clone().lock_owned().await;
        let nvim = self.free().await?;
        match nvim
            .ask_now("nvim_exec_lua", nvim::lua("end_for_next", vec![]))
            .await
        {
            Err(Trouble::Gone | Trouble::Waits | Trouble::Silent) if nvim.is_leaving() => Ok(turn),
            Err(trouble) => refused(trouble),
            Ok(_) => makes_no_sense(),
        }
    }

    /// It stays after all. What it said meanwhile did not count.
    pub fn stays(&self) {
        let stage = self.stage.borrow().clone();
        if let Stage::Ready(nvim) = stage {
            self.learn(&nvim);
        }
    }

    /// No Neovim takes its input any more.
    pub fn takes_no_more(&self) {
        *lock(&self.queue.waiting) = Waiting::Over;
    }

    /// It has never shown a file, such as when its setup hangs. So it ends without a word.
    pub fn leaves_unasked(&self) {
        if let Some(nvim) = self.connected() {
            nvim.leaves();
        }
    }

    /// Somebody at a window wants all editors to restart. The task goes on when this Neovim ends.
    fn restart_for_person(&self, nvim: &Nvim, saves: Vec<(ProgramId, u64)>) {
        tokio::spawn(restart::for_person(self.core.clone(), nvim.clone(), saves));
    }

    /// Does what `editor.lua` leaves to Kea of `:q` and its relatives. It never ends.
    async fn close_for_person(&self, nvim: &Nvim, mut quits: mpsc::UnboundedReceiver<Quit>) {
        while let Some(quit) = quits.recv().await {
            let own: Vec<_> = self.panes().into_iter().map(|(pane, _)| pane).collect();
            let panes;
            let (unsaved, named) = match quit {
                Quit::Restart(saves) => {
                    self.restart_for_person(nvim, saves);
                    continue;
                }
                Quit::Colours(language, parsers) => {
                    let core = self.core.clone();
                    tokio::spawn(colours::get(core, nvim.clone(), language, parsers));
                    continue;
                }
                Quit::Opens(opens) => {
                    let opened = commands::open_for_person(self.core.clone(), opens);
                    self.does(nvim, opened).await;
                    continue;
                }
                Quit::Calls(command, args) => {
                    let called = commands::call_for_person(self.core.clone(), command, args);
                    self.does(nvim, called).await;
                    continue;
                }
                Quit::Answered {
                    panes: named,
                    buffers,
                    saves,
                } => {
                    panes = named;
                    let about = About::Named(buffers.clone());
                    match saves {
                        true => (Unsaved::Save(about), Some(buffers)),
                        false => (Unsaved::Drop(about), Some(buffers)),
                    }
                }
                Quit::Typed {
                    pane,
                    closes,
                    drops,
                } => {
                    panes = self.core.look(|model| {
                        let mut beside = model.beside(pane);
                        beside.retain(|one| match closes {
                            Closes::Pane => *one == pane,
                            Closes::Editors => own.contains(one),
                            Closes::Others => *one != pane && model.runs_editor(*one),
                            Closes::Tab => true,
                        });
                        beside
                    });
                    match drops {
                        true => (Unsaved::Drop(About::All), None),
                        false => (Unsaved::Keep, None),
                    }
                }
            };
            if !matches!(unsaved, Unsaved::Drop(About::All)) {
                // When Neovim does not say it, nothing closes.
                let Ok(texts) = self.unsaved(&panes).await else {
                    continue;
                };
                // What no question named. Then the person is asked about all of it.
                let is_new = |(buffer, _): &(u64, String)| {
                    named.as_ref().is_none_or(|named| !named.contains(buffer))
                };
                if texts.iter().any(is_new) {
                    let ask = match named.is_some() || nvim.has_person() {
                        true => {
                            let panes = panes.iter().map(|pane| pane.0.into()).collect();
                            let text = |(buffer, file): (u64, String)| {
                                Value::Array(vec![buffer.into(), file.into()])
                            };
                            let texts = texts.into_iter().map(text).collect();
                            nvim::lua("ask_close", vec![Value::Array(panes), Value::Array(texts)])
                        }
                        false => nvim::lua("keeps_unsaved", vec![]),
                    };
                    nvim.tell("nvim_exec_lua", ask);
                    continue;
                }
            }
            // Apart, because this ends with Neovim, and the panes must still go then.
            let core = self.core.clone();
            let nvim = nvim.clone();
            // The answer is about the text of this Neovim. What else is in the tab closes by the rule for it.
            let (mine, rest): (Vec<_>, Vec<_>) = panes.into_iter().partition(|p| own.contains(p));
            tokio::spawn(async move {
                let closed = async {
                    commands::close(&core, mine, unsaved, Busy::Hide).await?;
                    commands::close(&core, rest, Unsaved::Keep, Busy::Hide).await
                };
                if let Err(refusal) = closed.await {
                    nvim.tell(
                        "nvim_exec_lua",
                        nvim::lua("not_closed", vec![refusal.why.into()]),
                    );
                }
            });
        }
        std::future::pending().await
    }

    /// Waits for it, so that the next one of the person comes after it. It goes on when this Neovim ends.
    async fn does(
        &self,
        nvim: &Nvim,
        work: impl Future<Output = Result<PaneId, Refusal>> + Send + 'static,
    ) {
        match tokio::spawn(work).await {
            Ok(Ok(there)) => *lock(&self.went) = Some(there),
            Ok(Err(refusal)) => {
                let says = nvim::lua("not_done", vec![refusal.why.into()]);
                nvim.tell("nvim_exec_lua", says);
            }
            Err(_) => {}
        }
        nvim.did_move();
    }

    // ---- Typing ----

    /// Gives a pane input, after all that came before it, and waits until Neovim took it.
    pub async fn types(&self, pane: PaneId, typed: Typed) -> Result<(), Refusal> {
        let (reply, answer) = oneshot::channel();
        self.queue(pane, typed, Reply::Answer(reply));
        answer.await.unwrap_or_else(|_| refused(Trouble::Gone))
    }

    fn queue(&self, pane: PaneId, typed: Typed, reply: Reply) {
        self.queue.push(Typing {
            pane,
            typed,
            reply,
            since: Instant::now(),
        });
    }

    /// The same for a client that typed it in a pane of another Neovim.
    pub fn types_from(&self, pane: PaneId, typed: Typed, from: Arc<Stream>, bytes: usize) {
        self.queue(pane, typed, Reply::Stream(from, bytes));
    }

    /// Where the keys of a person go who went to another pane with a key, such as with `Ctrl+W`: their window sends them
    /// to the pane before until it hears of that. `None`: they are not for this Neovim, and have gone there.
    async fn follow(&self, went: &mut Option<Last>, mut typing: Typing) -> Option<Typing> {
        let is_same = |went: &Last| {
            let both = went.typist.as_ref().zip(typing.typist());
            both.is_some_and(|(went, typist)| went.is_same_client(typist))
        };
        let Some(there) = went.as_ref().filter(|went| is_same(went)) else {
            return Some(typing);
        };
        let has_keys = |pane| self.core.look(|model| model.has_keys(pane));
        let Some(to) = has_keys(there.pane) else {
            // That pane is gone.
            *went = None;
            return Some(typing);
        };
        match &typing.typed {
            // The window went to this pane, so it knows.
            Typed::Keys(names)
                if names.is_empty() && has_keys(typing.pane) == Some(typing.pane) =>
            {
                *went = None;
                return Some(typing);
            }
            Typed::Keys(_) | Typed::Text { .. } if to != typing.pane => {}
            _ => return Some(typing),
        }
        if self.panes().iter().any(|(pane, _)| *pane == to) {
            typing.pane = to;
            return Some(typing);
        }
        if let Reply::Stream(from, bytes) = typing.reply {
            commands::types_there(&self.core, to, typing.typed, from, bytes).await;
        }
        None
    }

    async fn type_all(self) {
        let mut feed = Feed::default();
        let mut last = None;
        // Where a person went with a key.
        let mut went = None;
        loop {
            let typing = self.next(last.as_ref()).await;
            let Some(typing) = self.follow(&mut went, typing).await else {
                continue;
            };
            let Ok(turn) = self.turn.try_lock() else {
                self.queue.put_back(typing);
                drop(self.turn.lock().await);
                continue;
            };
            let typist = typing.typist().cloned();
            let needs_focus = typing.needs_focus();
            let can_move = typing.typed.can_move();
            let Typing {
                pane, typed, reply, ..
            } = typing;
            // What came too late for the input before is not from this one.
            lock(&self.went).take();
            let done = match typed {
                Typed::Room(room) => {
                    self.make_room(pane, room).await;
                    Ok(())
                }
                typed => {
                    self.changes_hands(typist.as_ref()).await;
                    let from = last.as_ref().map(|last| last.pane);
                    // One who typed it to the Neovim before this one saw no question of this one.
                    let sees_questions = typist.as_ref().is_some_and(|typist| {
                        self.connected().is_some_and(|nvim| {
                            nvim.draws_questions(typist) || !nvim.has_client(typist)
                        })
                    });
                    self.type_one(&mut feed, pane, typed, from, sees_questions)
                        .await
                }
            };
            let is_done = done.is_ok();
            if needs_focus && is_done {
                last = Some(Last {
                    pane,
                    typist: typist.clone(),
                });
            }
            // The next input must not begin with the rest of this one.
            feed.clear();
            match reply {
                Reply::Answer(reply) => drop(reply.send(done)),
                Reply::Stream(stream, bytes) => {
                    stream.passed(bytes, done.err().map(|refusal| refusal.reason));
                }
                Reply::Nobody => {}
            }
            drop(turn);
            if let Some(nvim) = self.connected() {
                nvim.look_again();
                if can_move && is_done {
                    nvim.moved().await;
                    let there = lock(&self.went).take();
                    // An agent says for each key where it goes.
                    if let Some(pane) = there.filter(|_| typist.is_some()) {
                        went = Some(Last { pane, typist });
                    }
                }
            }
        }
    }

    /// The next input. What goes to another pane waits while somebody is in the middle of a command that
    /// Neovim cannot go on with later: the rest of it would do something else.
    async fn next(&self, last: Option<&Last>) -> Typing {
        loop {
            let Some(typing) = self.queue.take(|_| true) else {
                self.queue.more.notified().await;
                continue;
            };
            let Some(last) = last else {
                return typing;
            };
            if !self.must_wait(last, &typing).await {
                return typing;
            }
            if typing.since.elapsed() >= HELD {
                typing.refuse(Refusal::new(Reason::NoAnswer, format!(
                        "somebody is in the middle of a command or a float in pane {}, which has the same \
                         Neovim. Try again when it is done, or end it: 'kea pane press {} escape'",
                        last.pane.0, last.pane.0
                    )));
                continue;
            }
            self.queue.put_back(typing);
            let ends_it = |next: &Typing| next.pane == last.pane || !next.needs_focus();
            if let Some(typing) = self.queue.take(ends_it) {
                return typing;
            }
            let _ = timeout(RETRY, self.queue.more.notified()).await;
        }
    }

    async fn must_wait(&self, last: &Last, next: &Typing) -> bool {
        let Some(typist) = &last.typist else {
            return false;
        };
        let is_same = next
            .typist()
            .is_some_and(|next| next.is_same_client(typist));
        if next.pane == last.pane || !next.needs_focus() || is_same {
            return false;
        }
        let Stage::Ready(nvim) = self.stage.borrow().clone() else {
            return false;
        };
        nvim.has_client(typist)
            && match nvim.lua("pause", vec![next.pane.0.into()]).await {
                Ok(can_go_on) => can_go_on == Value::Boolean(false),
                // A message is no command, and Escape only ends it.
                Err(Trouble::Waits) => nvim.shows_message().await == Ok(false),
                Err(_) => false,
            }
    }

    fn connected(&self) -> Option<Nvim> {
        match &*self.stage.borrow() {
            Stage::Ready(nvim) | Stage::Held(nvim) | Stage::SettingUp(nvim) => Some(nvim.clone()),
            Stage::Connecting => None,
        }
    }

    /// The clipboard is the one of whoever typed. So Neovim first runs what somebody else typed before.
    async fn changes_hands(&self, typist: Option<&Arc<Stream>>) {
        let Some(nvim) = self.connected() else {
            return;
        };
        if nvim.changes_typist(typist) {
            // Until all of it ran, the clipboard is nobody's. The next input tries again.
            nvim.typed_by(None);
            let settled = async {
                // Before it asks, it waits until Neovim ran its keys. It answers in the middle of a
                // `:sleep` too.
                while nvim.lua("is_idle", vec![]).await? != Value::Boolean(true) {
                    sleep(RETRY).await;
                }
                Ok::<_, Trouble>(())
            };
            if typist.is_some() && matches!(timeout(SETTLE, settled).await, Ok(Ok(()))) {
                nvim.typed_by(typist);
            }
        }
    }

    /// Before Neovim is ready, this is only kept: it gets its size then.
    async fn make_room(&self, pane: PaneId, room: EditorRoom) {
        let EditorRoom { size, area } = room;
        lock(&self.sizes).insert(pane, (size.cols.get(), size.rows.get()));
        let area = (area.cols.get().max(LEAST.0), area.rows.get().max(LEAST.1));
        *lock(&self.hidden) = area;
        let Stage::Ready(nvim) = self.stage.borrow().clone() else {
            return;
        };
        // What fails now is tried again with the next input.
        let _ = self.arrange(&nvim).await;
        if let Some(shown) = shown(&nvim).iter().find(|shown| shown.pane == pane) {
            let _ = self.fit(&nvim, shown).await;
        }
    }

    /// `from`: the pane that had the keys before. `sees_questions`: who typed it answers with [`Typed::Answer`].
    async fn type_one(
        &self,
        feed: &mut Feed,
        pane: PaneId,
        typed: Typed,
        from: Option<PaneId>,
        sees_questions: bool,
    ) -> Result<(), Refusal> {
        let mut ready = self.ready().await;
        let mut stage = self.stage.borrow().clone();
        let question = self.connected().and_then(|nvim| nvim.question());
        let is_choice = |question: &Question| matches!(question.answer, Answer::Choice { .. });
        match (&typed, &question) {
            // Somebody typed it before they saw the question, and a question is not for a paste.
            (Typed::Keys(names), Some(open)) if is_choice(open) && sees_questions => {
                let is_only_focus = names.is_empty();
                if !is_only_focus {
                    return Ok(());
                }
            }
            (Typed::Text { .. }, Some(open)) if is_choice(open) => {
                let why = "the editor asks something, so nothing was pasted";
                return refuse(Reason::NoAnswer, why);
            }
            (Typed::File { .. }, Some(_)) => {
                let why = "the editor asks something. Answer it first, and then open the file";
                return refuse(Reason::NoAnswer, why);
            }
            // The question is there to see, so nobody needs to hear why.
            (Typed::Restart, Some(_)) => return Ok(()),
            (Typed::Answer { number, .. }, open)
                if open.as_ref().is_none_or(|open| open.number != *number) =>
            {
                return refuse(Reason::NoAnswer, "this question is not open any more");
            }
            _ => {}
        }
        // Neovim 0.12 does not say which pane waits, and the key can be for another one. So nobody
        // answers there: the wait ends, and then the key goes to its own pane.
        if let (Err(_), Stage::SettingUp(nvim)) = (&ready, &stage)
            && matches!(typed, Typed::Keys(_))
            && self.has_another_open(pane)
        {
            end_waits(nvim, feed).await.or_else(refused)?;
            ready = self.ready().await;
            stage = self.stage.borrow().clone();
        }
        let nvim = match (ready, stage) {
            // A wheel or a move of the mouse goes to the pane under it, and changes nothing else.
            (Ok(nvim), _) if matches!(&typed, Typed::Mouse(mouse) if mouse.action != "press") => {
                nvim
            }
            (Ok(nvim), _) => {
                self.focus(&nvim, feed, pane, from).await.or_else(refused)?;
                nvim
            }
            // Its setup asks something, and a key can be the answer.
            (Err(_), Stage::SettingUp(nvim))
                if matches!(typed, Typed::Keys(_) | Typed::Answer { .. })
                    && !self.has_another_open(pane) =>
            {
                nvim
            }
            (Err(_), Stage::Held(nvim))
                if matches!(typed, Typed::Keys(_) | Typed::Answer { .. }) =>
            {
                self.focus(&nvim, feed, pane, from).await.or_else(refused)?;
                nvim
            }
            (Err(refusal), _) => return Err(refusal),
        };
        if !matches!(&typed, Typed::Keys(names) if names.is_empty()) {
            nvim.forget();
        }
        nvim.begins_key();
        match typed {
            Typed::Answer { answer, .. } => {
                let Some(question) = question else {
                    return refuse(Reason::NoAnswer, "no question is open");
                };
                let keys = answer.keys(&question)?;
                nvim.answers(question.number);
                lets_answer(&nvim).await;
                feed.keys(&keys);
            }
            Typed::Messages => nvim.tell("nvim_exec_lua", nvim::lua("messages", vec![])),
            Typed::Hover(cell) => {
                let cell = cell.into_iter().flat_map(|(row, col)| [row, col]);
                let args = [Value::from(pane.0)].into_iter();
                let args = args.chain(cell.map(Value::from)).collect();
                nvim.tell("nvim_exec_lua", nvim::lua("hover", args));
            }
            Typed::Faults(row) => {
                let args = vec![pane.0.into(), row.into()];
                nvim.tell("nvim_exec_lua", nvim::lua("open_faults", args));
            }
            Typed::Fix { card, fix } => {
                let args = vec![card.into(), (fix as u64).into()];
                nvim.tell("nvim_exec_lua", nvim::lua("fix", args));
            }
            Typed::Page(what, args) => {
                nvim.tell(
                    "nvim_exec_lua",
                    nvim::lua(&format!("page_{}", what.name()), args),
                );
            }
            Typed::Choose { nth, text } => {
                let args = vec![(nth as u64).into(), text.into()];
                nvim.tell("nvim_exec_lua", nvim::lua("choose", args));
            }
            Typed::Show(buffer) => {
                let shown = nvim.lua("show_buffer", vec![buffer.into()]).await;
                if shown.or_else(refused)?.as_bool() != Some(true) {
                    return refuse(Reason::Command, "this text is not there any more");
                }
            }
            Typed::Restart => {
                feed.keys("<C-\\><C-n><C-\\><C-n>");
                empty(&nvim, feed).await?;
                self.restart_for_person(&nvim, Vec::new());
            }
            Typed::File { file, at } => {
                // As a key, because only a key ends Insert mode or a selection. Twice, because a command that waits
                // for its last letter, such as Ctrl+R, takes the first one.
                feed.keys("<C-\\><C-n><C-\\><C-n>");
                empty(&nvim, feed).await?;
                let args = vec![path(file), line_of(at), column_of(at)];
                nvim.lua("turn_to", args).await.or_else(refused)?;
                self.learn(&nvim);
            }
            Typed::Keys(names) => {
                // A command, or a client that has the question as rows.
                let is_held = matches!(&*self.stage.borrow(), Stage::Held(_));
                let wants_text = |open: &Question| matches!(open.answer, Answer::Text { .. });
                let is_odd = question.as_ref().is_some_and(wants_text)
                    && nvim.asks_key().await.or_else(refused)?;
                let answers = question.is_some() && !sees_questions
                    || is_odd
                    || is_held && nvim.asks_key().await.or_else(refused)?;
                let is_no_answer = |name: &&String| {
                    answers && question.as_ref().is_some_and(|open| !open.takes(name))
                };
                let names = names.iter().skip_while(is_no_answer);
                let keys: String = names.map(|name| keys::named(name)).collect();
                if answers && !keys.is_empty() {
                    lets_answer(&nvim).await;
                }
                feed.keys(&keys);
            }
            Typed::Text { text, enter } => {
                // No program and no mapping reads a paste as keys. `-1`: all of it at once.
                // A terminal of Neovim's own would pass control characters on to its program.
                let text = kea_term::without_keys(&text);
                let paste = vec![text.into(), true.into(), Value::from(-1)];
                nvim.ask("nvim_paste", paste).await.or_else(refused)?;
                if enter {
                    feed.keys("<CR>");
                }
            }
            Typed::Mouse(mouse) => feed.mouse(mouse),
            // The queue does it itself.
            Typed::Room(_) => {}
        }
        empty(&nvim, feed).await
    }

    /// Makes the window of a pane the current one, which gets the keys. The mode ends in the one
    /// before, or a half-typed command there would go on here. `editor.lua` goes on with it when that
    /// pane gets the keys again.
    async fn focus(
        &self,
        nvim: &Nvim,
        feed: &mut Feed,
        pane: PaneId,
        from: Option<PaneId>,
    ) -> Result<(), Trouble> {
        let last = nvim
            .said
            .borrow()
            .as_ref()
            .and_then(|said| said.get(1)?.as_u64());
        // Neovim itself can have gone to this window, with the keys for another pane.
        if last == Some(pane.0) && from.is_none_or(|from| from == pane) {
            return Ok(());
        }
        // Each Escape ends one wait, and another can come after it.
        for _ in 0..10 {
            match nvim.lua("pause", vec![pane.0.into()]).await {
                Err(Trouble::Waits) => escape(nvim, feed).await?,
                paused => {
                    paused?;
                    break;
                }
            }
        }
        feed.keys("<C-\\><C-n>");
        empty(nvim, feed)
            .await
            .map_err(|why| Trouble::Refused(why.why))?;
        nvim.lua("focus", vec![pane.0.into()]).await.map(drop)
    }

    /// Whether this Neovim has a window for another pane than this one. Its setup is done then.
    fn has_another_open(&self, pane: PaneId) -> bool {
        let is_open = |editor: &state::Editor| matches!(editor.window, Window::Open);
        let panes = self.panes();
        panes
            .iter()
            .any(|(id, editor)| *id != pane && is_open(editor))
    }
}

// ---- One stream of a client ----

/// The pane that a stream shows.
pub struct Shows {
    editor: Editor,
    pane: PaneId,
    nvim: Viewed,
    said: watch::Receiver<nvim::Said>,
    pasting: Mutex<Pasting>,
}

/// The pieces of a paste that came.
enum Pasting {
    Some(String),
    /// The rest of it is dropped too.
    TooLong,
}

impl Editor {
    /// The Neovim to show, when it can draw or asks something.
    pub async fn to_show(&self) -> Result<Nvim, Refusal> {
        match self.ready().await {
            Ok(nvim) => Ok(nvim),
            Err(refusal) => self.connected().ok_or(refusal),
        }
    }

    pub fn shows(&self, nvim: &Nvim, pane: PaneId) -> Shows {
        Shows {
            editor: self.clone(),
            pane,
            nvim: nvim.viewed(),
            said: nvim.said.clone(),
            pasting: Mutex::new(Pasting::Some(String::new())),
        }
    }
}

impl Shows {
    pub fn pane(&self) -> PaneId {
        self.pane
    }

    pub fn give_picture(&self, stream: &Arc<Stream>) {
        self.nvim.give_picture(stream, &self.said.borrow());
    }

    pub fn again(&self, stream: &Arc<Stream>) {
        self.nvim.again(stream);
    }

    pub fn pasted(&self, stream: &Arc<Stream>, paste: u64, text: String) {
        self.nvim.pasted(stream, paste, text);
    }

    /// The client attached, typed, or has a new room.
    pub fn used(&self, stream: &Arc<Stream>, room: Option<EditorRoom>) {
        self.make_room(self.nvim.used(stream, room));
    }

    pub fn leave(&self, stream: &Arc<Stream>) {
        self.make_room(self.nvim.leave(stream));
    }

    /// In the queue, so that Neovim answers the next key in it.
    fn make_room(&self, room: Option<EditorRoom>) {
        if let Some(room) = room {
            let room = Typed::Room(room);
            self.editor.queue(self.pane, room, Reply::Nobody);
        }
    }

    /// One frame of input.
    pub fn types(&self, stream: &Arc<Stream>, bytes: &[u8]) {
        let len = bytes.len();
        let typed = match Input::decode(bytes) {
            Some(Input::Keys(names)) if names.iter().all(|name| is_key(name)) => Typed::Keys(names),
            Some(Input::Mouse(mouse)) => Typed::Mouse(mouse),
            Some(Input::Answer { question, choice }) => Typed::Answer {
                number: question,
                answer: Said::Choice(choice),
            },
            Some(Input::Hover(cell)) => Typed::Hover(cell),
            Some(Input::Faults(row)) => Typed::Faults(row),
            Some(Input::Fix { card, fix }) => Typed::Fix { card, fix },
            Some(Input::Choose { nth, text }) => Typed::Choose { nth, text },
            Some(Input::Page(what, args)) => Typed::Page(what, args),
            Some(Input::Messages) => Typed::Messages,
            Some(Input::Paste { text, is_last }) => {
                let mut pasting = lock(&self.pasting);
                match &mut *pasting {
                    Pasting::Some(before) if before.len() + text.len() <= MOST_COPIED => {
                        *before += &text;
                    }
                    Pasting::Some(_) => *pasting = Pasting::TooLong,
                    Pasting::TooLong => {}
                }
                if !is_last {
                    let is_lost = matches!(*pasting, Pasting::TooLong);
                    return stream.passed(len, is_lost.then_some(Reason::NoRoom));
                }
                match std::mem::replace(&mut *pasting, Pasting::Some(String::new())) {
                    Pasting::Some(text) => Typed::Text { text, enter: false },
                    Pasting::TooLong => return stream.passed(len, Some(Reason::NoRoom)),
                }
            }
            Some(Input::Keys(_)) | None => {
                return stream.passed(len, Some(Reason::InvalidParams));
            }
        };
        self.used(stream, None);
        // Also when the window goes to a pane: it sends an input without a key then.
        if typed.needs_focus() {
            self.editor.core.person_types_in(self.pane);
        }
        let reply = Reply::Stream(stream.clone(), len);
        self.editor.queue(self.pane, typed, reply);
    }
}

fn is_key(name: &str) -> bool {
    name.parse::<kea_term::Key>().is_ok()
}

/// Ends what Neovim waits for, before this server could put its script into it.
async fn end_waits(nvim: &Nvim, feed: &mut Feed) -> Result<(), Trouble> {
    for _ in 0..10 {
        if !nvim.waits().await? {
            break;
        }
        escape(nvim, feed).await?;
    }
    Ok(())
}

/// `editor.lua` keeps every key from a question with choices, but for the next one now.
async fn lets_answer(nvim: &Nvim) {
    // While the setup asks, it is not there yet, and keeps nothing.
    let _ = nvim
        .send_soon("nvim_exec_lua", nvim::lua("lets_answer", vec![]))
        .await;
}

async fn escape(nvim: &Nvim, feed: &mut Feed) -> Result<(), Trouble> {
    if nvim.asks_key().await? {
        lets_answer(nvim).await;
    }
    feed.keys("<Esc>");
    let sent = empty(nvim, feed).await;
    sent.map_err(|why| Trouble::Refused(why.why))
}

/// Gives Neovim all that the queue has.
async fn empty(nvim: &Nvim, feed: &mut Feed) -> Result<(), Refusal> {
    loop {
        match feed.step() {
            Step::Done => return Ok(()),
            Step::Mouse(event) => {
                let event = mouse(event);
                (nvim.send_soon("nvim_input_mouse", event).await).or_else(refused)?;
                // Neovim keeps only the place of the last event (`:help nvim_input_mouse()`), so the next
                // one must not come before it did this one. It answers this only then.
                nvim.waits().await.or_else(refused)?;
            }
            Step::Keys(keys) => {
                let sent = keys.len();
                let taken = match nvim.send_soon("nvim_input", vec![keys.into()]).await {
                    Err(Trouble::Silent) => {
                        let why = "Neovim does not answer: it is busy. It can still get these keys \
                                   when it goes on";
                        return refuse(Reason::NoAnswer, why);
                    }
                    taken => taken.or_else(refused)?,
                };
                let taken = taken
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(0);
                match feed.took(sent, taken) {
                    Took::All => {}
                    Took::Full => {
                        ran_all(nvim).await.or_else(refused)?;
                        if !frees_itself(nvim).await.or_else(refused)? {
                            for event in feed.free() {
                                nvim.tell("nvim_input_mouse", mouse(event));
                            }
                        }
                    }
                    Took::Nothing { .. } => {
                        let why = "Neovim takes no keys any more, so the rest of them is dropped";
                        return refuse(Reason::InputFull, why);
                    }
                }
            }
        }
    }
}

/// Waits until Neovim ran the keys that it took: it does a request like this one only then, or waits
/// for a key.
async fn ran_all(nvim: &Nvim) -> Result<(), Trouble> {
    sleep(RETRY).await;
    let idle = nvim.send(
        "nvim_exec_lua",
        vec!["return 0".into(), Value::Array(vec![])],
    );
    tokio::pin!(idle);
    loop {
        tokio::select! {
            done = &mut idle => return done.map(drop),
            () = sleep(RETRY) => if nvim.waits().await? {
                return Ok(());
            },
        }
    }
}

async fn frees_itself(nvim: &Nvim) -> Result<bool, Trouble> {
    let info = nvim.send_soon("nvim_get_api_info", vec![]).await?;
    let version = info
        .as_array()
        .and_then(|info| field(info.get(1)?, "version"));
    let part = |name| version.and_then(|version| field(version, name)?.as_u64());
    Ok((part("major").unwrap_or(0), part("minor").unwrap_or(0)) >= FREES)
}

fn mouse(event: Mouse) -> Vec<Value> {
    vec![
        event.button.into(),
        event.action.into(),
        event.modifier.into(),
        event.grid.into(),
        event.row.into(),
        event.col.into(),
    ]
}

async fn resize_screen(nvim: &Nvim, (cols, rows): (u16, u16)) -> Result<(), Trouble> {
    let size = vec![cols.into(), rows.into()];
    nvim.send_soon("nvim_ui_try_resize", size).await.map(drop)
}

/// Buffers with text that is not saved, each with its file.
fn texts_of(said: &Value) -> Option<Vec<(u64, String)>> {
    let texts = said.as_array()?.iter().map(|one| {
        let [buffer, file] = one.as_array()?.as_slice() else {
            return None;
        };
        Some((buffer.as_u64()?, text(file)?))
    });
    texts.collect()
}

/// The window that a pane shows, as `editor.lua` tells it.
struct Shown {
    pane: PaneId,
    window: u64,
    /// Empty: it has no file.
    file: Text,
    size: (u16, u16),
    unsaved: bool,
    selection: Option<Selection>,
    cursor: Option<Spot>,
    is_help: bool,
    /// Which file of a review it is, for the header.
    review: Option<String>,
}

fn shown(nvim: &Nvim) -> Vec<Shown> {
    let said = nvim.said.borrow();
    let panes = said.as_ref().and_then(|said| said.first()?.as_array());
    let read = |entry: &Value| {
        let entry = entry.as_array()?;
        let number = |i: usize| entry.get(i).and_then(Value::as_u64);
        let cells = |i: usize| number(i).and_then(|n| u16::try_from(n).ok());
        let file = match entry.get(2)? {
            Value::String(name) => OsString::from_vec(name.as_bytes().to_vec()),
            _ => return None,
        };
        Some(Shown {
            pane: PaneId(number(0)?),
            window: number(1)?,
            file: file.into(),
            size: (cells(3)?, cells(4)?),
            unsaved: entry.get(5).and_then(Value::as_bool) == Some(true),
            selection: entry.get(6).and_then(selection),
            cursor: entry.get(7).and_then(spot),
            is_help: entry.get(8).and_then(Value::as_bool) == Some(true),
            review: entry
                .get(9)
                .and_then(text)
                .map(|says| crate::pick::harmless(&says)),
        })
    };
    panes.into_iter().flatten().filter_map(read).collect()
}

pub fn spot(value: &Value) -> Option<Spot> {
    let [line, column, byte] = value.as_array()?.as_slice() else {
        return None;
    };
    Some(Spot {
        line: line.as_u64()?,
        column: column.as_u64()?,
        byte: byte.as_u64()?,
    })
}

/// What `selection` of `editor.lua` gives, and more can come behind it.
fn selection(value: &Value) -> Option<Selection> {
    let [kind, start, end, ..] = value.as_array()?.as_slice() else {
        return None;
    };
    Some(Selection {
        kind: match kind.as_str()? {
            "chars" => Selected::Chars,
            "lines" => Selected::Lines,
            "block" => Selected::Block,
            _ => return None,
        },
        start: spot(start)?,
        end: spot(end)?,
    })
}

/// A text of Neovim, which can have bytes that are no UTF-8.
pub fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(String::from_utf8_lossy(text.as_bytes()).into_owned()),
        _ => None,
    }
}

/// A path of Neovim.
pub fn file(value: &Value) -> Option<Text> {
    use std::os::unix::ffi::OsStringExt;
    match value {
        Value::String(name) => Some(OsString::from_vec(name.as_bytes().to_vec()).into()),
        _ => None,
    }
}

fn holds(kind: &Value, name: &Value) -> Option<Holds> {
    let name = match name {
        Value::String(name) => Text::from(OsString::from_vec(name.as_bytes().to_vec())),
        _ => return None,
    };
    Some(match kind.as_str()? {
        "file" => Holds::File { file: name },
        "unnamed" => Holds::Unnamed,
        "help" => Holds::Help { name },
        "terminal" => Holds::Terminal { name },
        _ => Holds::Other { name },
    })
}

fn view(pane: PaneId, folder: Option<Text>, seen: &Value) -> Option<EditorView> {
    let [
        kind,
        name,
        unsaved,
        mode,
        cursor,
        lines,
        first,
        last,
        selected,
    ] = seen.as_array()?.as_slice()
    else {
        return None;
    };
    let selected_text = || {
        let more = selected.as_array()?;
        Some(SelectedText {
            range: selection(selected)?,
            text: text(more.get(3)?)?,
            cut: more.get(4)?.as_bool()?,
        })
    };
    // `:help mode()`: the first letter says it, but for what comes after `d`.
    let mode = match mode.as_str()? {
        mode if mode.starts_with("no") => "operator",
        mode => match mode.chars().next()? {
            'n' => "normal",
            'v' | 'V' | '\u{16}' => "visual",
            's' | 'S' | '\u{13}' => "select",
            'i' => "insert",
            'R' => "replace",
            'c' => "command",
            't' => "terminal",
            _ => "other",
        },
    };
    Some(EditorView {
        pane,
        holds: holds(kind, name)?,
        folder,
        unsaved: unsaved.as_bool()?,
        mode: mode.to_owned(),
        command_line: None,
        question: None,
        cursor: spot(cursor)?,
        lines: lines.as_u64()?,
        in_view: InView {
            first: first.as_u64()?,
            last: last.as_u64()?,
        },
        selection: selected_text(),
    })
}

/// What `editor.lua` says of the colours of a text. It counts in bytes of its lines, and a preview shows them
/// differently.
fn colours(said: &Value, code: &Code) -> Option<Colours> {
    let [highlights, marks] = said.as_array()?.as_slice() else {
        return None;
    };
    let highlight = |one: &Value| {
        let [name, bold, italic, underline] = one.as_array()?.as_slice() else {
            return None;
        };
        Some(Highlight {
            name: text(name)?,
            bold: bold.as_bool()?,
            italic: italic.as_bool()?,
            underline: underline.as_bool()?,
        })
    };
    let highlights: Vec<_> =
        (highlights.as_array()?.iter().map(highlight)).collect::<Option<_>>()?;
    let lines: Vec<_> = code.lines().collect();
    let mark = |one: &Value| {
        let mut numbers = one.as_array()?.iter().map(Value::as_u64);
        let mut next = || usize::try_from(numbers.next()??).ok();
        let (row, from, to, highlight) = (next()?, next()?, next()?, next()?);
        let line = lines.get(row)?;
        let at = |byte| preview::character(line, byte);
        Some((row as u32, at(from), at(to), highlight as u32))
    };
    let marks = marks.as_array()?.iter().map(mark).collect::<Option<_>>()?;
    Some(Colours { highlights, marks })
}

fn passage(read: &Value) -> Option<Passage> {
    let [kind, name, unsaved, lines, last, said, cut] = read.as_array()?.as_slice() else {
        return None;
    };
    Some(Passage {
        holds: holds(kind, name)?,
        unsaved: unsaved.as_bool()?,
        lines: lines.as_u64()?,
        last: last.as_u64()?,
        text: text(said)?,
        cut: cut.as_bool()?,
    })
}

/// The size of the grid is the one of the pane, whatever Neovim's own layout says. All in one step,
/// because the tab page of the window must be the current one for it.
async fn resize(nvim: &Nvim, window: u64, size: (u16, u16)) -> Result<(), Trouble> {
    let grid = grid_of(nvim, window)?;
    let kept = vec![window.into(), size.0.into(), size.1.into()];
    let calls = vec![
        call("nvim_exec_lua", nvim::lua("keep_size", kept)),
        call_lua("visit", window),
        call_size(grid, size),
        call_lua("leave", window),
    ];
    all_at_once(nvim, calls).await
}

fn grid_of(nvim: &Nvim, window: u64) -> Result<u64, Trouble> {
    let grid = nvim.screen(|screen| screen.id_of(window));
    grid.ok_or_else(|| Trouble::Refused("it did not draw this window yet".to_owned()))
}

fn call(method: &str, params: Vec<Value>) -> Value {
    Value::Array(vec![method.into(), Value::Array(params)])
}

fn call_lua(name: &str, window: u64) -> Value {
    call("nvim_exec_lua", nvim::lua(name, vec![window.into()]))
}

fn call_size(grid: u64, (cols, rows): (u16, u16)) -> Value {
    let size = vec![grid.into(), cols.into(), rows.into()];
    call("nvim_ui_try_resize_grid", size)
}

/// No key and no other request comes between these calls.
async fn all_at_once(nvim: &Nvim, calls: Vec<Value>) -> Result<(), Trouble> {
    let calls = vec![Value::Array(calls)];
    let done = nvim.ask("nvim_call_atomic", calls).await?;
    // `[results, error]`, and an error is `[which, type, text]`.
    match done.as_array().and_then(|done| done.get(1)?.as_array()) {
        Some(error) => {
            let why = error.get(2).and_then(Value::as_str).unwrap_or_default();
            // It stopped in the middle.
            nvim.tell("nvim_exec_lua", nvim::lua("leave", vec![]));
            Err(Trouble::of(why.to_owned()))
        }
        None => Ok(()),
    }
}

fn size_of(screen: &screen::Screen, window: u64) -> Option<(u16, u16)> {
    let (_, grid) = screen.grid_of(window)?;
    let cells = |n: usize| u16::try_from(n).ok();
    Some((cells(grid.cols())?, cells(grid.rows().len())?))
}

fn sizes(editor: &Editor) -> MutexGuard<'_, BTreeMap<PaneId, (u16, u16)>> {
    lock(&editor.sizes)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A line and a character of it, both from 1.
pub type At = (u64, u64);

fn line_of(at: Option<At>) -> Value {
    at.map_or(Value::Nil, |(line, _)| line.into())
}

fn column_of(at: Option<At>) -> Value {
    at.map_or(Value::Nil, |(_, column)| column.into())
}

/// A path as Neovim takes it: bytes, which need not be UTF-8.
pub fn path(file: Text) -> Value {
    let bytes = OsString::from(file).into_vec();
    match String::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(bytes) => Value::Binary(bytes.into_bytes()),
    }
}

pub fn makes_no_sense<T>() -> Result<T, Refusal> {
    refuse(Reason::System, "Neovim gave an answer that makes no sense")
}

fn refused<T>(trouble: Trouble) -> Result<T, Refusal> {
    Err(refusal(trouble))
}

/// Why a pane does not close: these files have text too, and nobody spoke about them.
fn more_unsaved(files: &[String]) -> String {
    let named = |file: &String| match &file[..] {
        "" => "text without a file name".to_owned(),
        file => file.to_owned(),
    };
    let files: Vec<_> = files.iter().map(named).collect();
    format!(
        "nothing closed, because there is more text that is not saved: {}. 'kea edit' shows such a \
         file in a pane, where you can save or drop it. In the editor, ':wa' saves all, and ':qa!' \
         drops all",
        files.join(", ")
    )
}

/// What a person reads.
fn refusal(trouble: Trouble) -> Refusal {
    let (reason, why) = match trouble {
        Trouble::Waits => (
            Reason::NoAnswer,
            "Neovim waits for a key, such as the answer to a question or the rest of a command. \
             'kea pane capture' shows it, and 'kea pane press escape' mostly ends it",
        ),
        Trouble::Silent => (Reason::NoAnswer, "Neovim does not answer: it is busy"),
        Trouble::Gone => (Reason::Ended, "Neovim has ended"),
        Trouble::Refused(why) => {
            // After it come the places in the code.
            let why = why.lines().next().unwrap_or_default();
            let why = why.trim_start_matches("Lua: ");
            let why = format!("Neovim says: {why}");
            return Refusal {
                reason: Reason::System,
                why,
                cause: None,
            };
        }
    };
    Refusal {
        reason,
        why: why.to_owned(),
        cause: None,
    }
}
