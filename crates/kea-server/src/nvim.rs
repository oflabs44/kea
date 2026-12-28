//! The connection to one Neovim: requests, the picture that it draws, and the clients that see it.

use std::collections::BTreeMap;
use std::io;
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_nvim::card::CARD;
use kea_nvim::command::{FILES, HISTORY, MATCHES, TYPES};
use kea_nvim::hints::KEYS;
use kea_nvim::menu::ABOUT;
use kea_nvim::page::PAGE;
use kea_nvim::rpc::{self, Message, Reader};
use kea_nvim::screen::{FOLDS, Pane, Screen};
use kea_nvim::talk::{Answer, NOTE, OVER, PROGRESS, Question, REFUSES, SECRET};
use kea_nvim::view::{Draws, Follower, View};
use kea_nvim::{Value, field};
use kea_protocol::client::{self, Cells, EditorRoom, Event, MOST_COPIED, Register};
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Asked, PaneId};
use kea_protocol::worker::{Place, ProgramId, Size};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, timeout};

use crate::editor::{self, Opens};
use crate::model::Refusal;
use crate::registry::Object;
use crate::streams::Stream;

/// How long the next key waits for the one before it: until Neovim did it, and then until Kea has the pane for it.
const BUSY: Duration = Duration::from_millis(100);
const MOVE: Duration = Duration::from_secs(5);
/// After this time, Neovim has begun with a key, and says whether it waits for the rest of a command.
const BEGUN: Duration = Duration::from_millis(20);
/// How long Neovim may do something else, such as a long search, before a request gives up.
const SILENT: Duration = Duration::from_secs(5);
/// The same when it did not answer the request before either. It still gets this one.
const STILL_SILENT: Duration = Duration::from_millis(20);
/// The pause between two looks whether Neovim waits for a key.
const LOOK: Duration = Duration::from_millis(100);
/// How long a client may take to say what is in its clipboard. Neovim does nothing else meanwhile.
const PASTE: Duration = Duration::from_secs(2);

/// The pause between two events with notes. A plugin can say something without end.
const NOTES: Duration = Duration::from_millis(100);

const ENDED: &str = "Neovim has ended";

/// Why a request has no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// Neovim waits for a key: the rest of a sequence (after `g`), or an answer to a question. Until
    /// then it does only a few requests (`:help api-fast`).
    Waits,
    Silent,
    /// The connection ended, and most likely Neovim too.
    Gone,
    /// Neovim did it, and it failed.
    Refused(String),
}

/// `editor.lua` raises it when somebody must end a command before Neovim can draw.
const WAITS: &str = "kea_waits";

impl Trouble {
    pub fn of(why: String) -> Trouble {
        match why.contains(WAITS) {
            true => Trouble::Waits,
            false => Trouble::Refused(why),
        }
    }
}

type Reply = oneshot::Sender<Result<Value, Trouble>>;

/// What the last `kea_panes` of `editor.lua` said, as it came. `None`: nothing yet, so the setup of
/// the person is not done.
pub type Said = Option<Vec<Value>>;

#[derive(Clone)]
pub struct Nvim {
    shared: Arc<Shared>,
    /// What this Neovim said about its panes. It ends with the connection.
    pub said: watch::Receiver<Said>,
}

struct Shared {
    out: mpsc::UnboundedSender<Vec<u8>>,
    open: Mutex<Open>,
    drawn: Mutex<Drawn>,
    /// The panes that a person closes with a command of Neovim.
    quits: mpsc::UnboundedSender<Quit>,
    /// How many of them can take the person to another pane, and are not done yet.
    moves: watch::Sender<usize>,
    /// Where it has the lines of the comments, as `comments.lua` said it last.
    moved_comments: watch::Sender<Vec<Value>>,
    /// Whether it ran the last key.
    ran: watch::Sender<bool>,
    /// Some client does not have the last notes yet.
    late: Notify,
    /// It said something, which can be a note.
    said_more: Notify,
    /// The requests of Neovim for a clipboard that wait for this client.
    pastes: Mutex<BTreeMap<u32, Arc<Stream>>>,
    /// Neovim can have begun or stopped to wait for a key, which it does not say.
    look: Notify,
    /// The size that its whole screen was asked to have last. It can have another one: it keeps room for
    /// its windows.
    asked: Mutex<(u16, u16)>,
    /// It did not answer a request in time, and none since then.
    is_silent: AtomicBool,
    /// It has nothing to lose and ends now, and another one starts for its panes.
    is_leaving: AtomicBool,
}

/// What `editor.lua` leaves to Kea of the commands that close panes.
pub enum Quit {
    /// A person typed one, such as `:q`.
    Typed {
        pane: PaneId,
        closes: Closes,
        /// Text that is not saved goes (`!`).
        drops: bool,
    },
    /// The person said what becomes of the text in these panes.
    Answered {
        panes: Vec<PaneId>,
        /// The text that the question named.
        buffers: Vec<u64>,
        /// Else it goes.
        saves: bool,
    },
    /// The person split a pane, or opened a tab.
    Opens(Opens),
    /// A command of Kea, with its arguments.
    Calls(String, Object),
    /// All editors restart, after the text in these buffers is saved: those that the question named.
    Restart(Vec<(ProgramId, u64)>),
    /// The person said yes to the finer colours of a language: its name, and its parsers.
    Colours(String, Vec<String>),
}

/// The panes that such a command means.
#[derive(Clone, Copy)]
pub enum Closes {
    /// `:q`, `:close`.
    Pane,
    /// Each pane of the tab that has this Neovim (`:qa`).
    Editors,
    /// Each editor of the tab but this one (`:only`).
    Others,
    /// `:tabclose`.
    Tab,
}

/// What Neovim draws, and who sees it.
#[derive(Default)]
struct Drawn {
    screen: Screen,
    /// The events since the last `flush`. While there are some, the picture is not whole.
    events: Vec<Value>,
    waits: bool,
    rows: Rows,
    /// `editor.lua` says when the command ended that writes something now.
    awaits_end: bool,
    /// The number of the last question that somebody answered.
    answered: u64,
    /// Whoever used this Neovim last is at the end.
    clients: Vec<Client>,
    /// The client that the last input came from. `None`: from a command, such as one of an agent.
    typist: Option<Weak<Stream>>,
}

/// Whether Neovim sent the rows of its windows to this server.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Rows {
    #[default]
    NotYet,
    /// It had a server before, and sends them only after somebody ends a command.
    Held,
    Sent,
}

struct Client {
    stream: Arc<Stream>,
    pane: PaneId,
    /// `None`: it only looks.
    room: Option<EditorRoom>,
    draws: Draws,
    has: Has,
    clipboard: Gives,
    /// How many bytes were made for it.
    at: u64,
}

/// Whether a client is asked for its clipboard.
#[derive(Clone, Copy, PartialEq)]
enum Gives {
    Asked,
    /// It did not answer. Each time holds up Neovim, so it is not asked again before its next input.
    Silent,
}

/// What a client has.
enum Has {
    Nothing,
    /// It gets a picture as soon as there is a whole one.
    Wants,
    Picture(Box<View>),
}

/// The requests that wait for their answer.
enum Open {
    Live {
        last: u32,
        waiting: BTreeMap<u32, Reply>,
    },
    /// The connection ended.
    Over,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Nvim {
    /// Talks over this connection, until it ends or the last copy of what this gives is gone.
    pub fn over(stream: UnixStream) -> (Nvim, mpsc::UnboundedReceiver<Quit>) {
        let (mut from, mut to) = stream.into_split();
        let (out, mut frames) = mpsc::unbounded_channel::<Vec<u8>>();
        let (tell, said) = watch::channel(None);
        let (quits, wanted) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            out,
            open: Mutex::new(Open::Live {
                last: 0,
                waiting: BTreeMap::new(),
            }),
            drawn: Mutex::default(),
            quits,
            moves: watch::Sender::new(0),
            moved_comments: watch::Sender::default(),
            ran: watch::Sender::new(false),
            late: Notify::new(),
            said_more: Notify::new(),
            pastes: Mutex::default(),
            look: Notify::new(),
            asked: Mutex::new((0, 0)),
            is_silent: AtomicBool::new(false),
            is_leaving: AtomicBool::new(false),
        });
        // So no note has the number of one from before, of another Neovim in the same panes or for another server.
        let begins = SystemTime::now().duration_since(UNIX_EPOCH);
        let begins = begins.map_or(0, |since| since.as_millis() as u64);
        lock(&shared.drawn).screen.count_notes_from(begins);
        let reads = Arc::downgrade(&shared);
        tokio::spawn(async move {
            let read = async {
                let mut reader = Reader::default();
                let mut bytes = vec![0; 64 << 10];
                loop {
                    let n = from.read(&mut bytes).await?;
                    let Some(shared) = reads.upgrade().filter(|_| n > 0) else {
                        return Ok::<_, io::Error>(());
                    };
                    reader.push(&bytes[..n]);
                    for message in reader.read()? {
                        shared.hear(message, &tell);
                    }
                    shared.said_more.notify_one();
                }
            };
            let write = async {
                while let Some(frame) = frames.recv().await {
                    to.write_all(&frame).await?;
                }
                Ok::<_, io::Error>(())
            };
            // Either end is the end of both.
            let _ = tokio::select! {
                ended = read => ended,
                ended = write => ended,
            };
            if let Some(shared) = reads.upgrade() {
                // Whoever waits hears it, because its reply is dropped.
                *lock(&shared.open) = Open::Over;
                shared.end();
            }
        });
        (Nvim { shared, said }, wanted)
    }

    /// Where the lines of the comments are, each time that Neovim says it.
    pub fn moved_comments(&self) -> watch::Receiver<Vec<Value>> {
        self.shared.moved_comments.subscribe()
    }

    /// The picture, as far as Neovim sent it.
    pub fn screen<R>(&self, look: impl FnOnce(&Screen) -> R) -> R {
        look(&lock(&self.shared.drawn).screen)
    }

    /// What somebody types in the command line, when this pane has the keys.
    pub fn command_line(&self, pane: PaneId) -> Option<String> {
        let drawn = lock(&self.shared.drawn);
        let is_current = drawn.pane(&self.said.borrow(), pane).is_current;
        let line = drawn.screen.command_line().filter(|_| is_current);
        line.map(|line| line.whole())
    }

    /// What it asks now. Nobody gets two answers to one question.
    pub fn question(&self) -> Option<Question> {
        let drawn = lock(&self.shared.drawn);
        let question = drawn.screen.question()?;
        let is_choice = matches!(question.answer, Answer::Choice { .. });
        (!is_choice || question.number > drawn.answered).then_some(question)
    }

    /// The errors that it said, the oldest first.
    pub fn errors(&self) -> Vec<String> {
        let drawn = lock(&self.shared.drawn);
        drawn.screen.errors().collect()
    }

    /// For a person or an agent who has no window.
    pub fn asked(&self, pane: PaneId) -> Option<Asked> {
        let is_current = {
            let drawn = lock(&self.shared.drawn);
            drawn.pane(&self.said.borrow(), pane).is_current
        };
        let question = self.question().filter(|_| is_current)?;
        let choices = match question.answer {
            Answer::Choice { choices, .. } => choices.into_iter().map(|one| one.label).collect(),
            Answer::Text { .. } => Vec::new(),
        };
        Some(Asked {
            number: question.number,
            text: question.says,
            choices,
        })
    }

    pub fn answers(&self, question: u64) {
        lock(&self.shared.drawn).answered = question;
    }

    /// The next key goes to Neovim, so what it said before is old.
    pub fn forget(&self) {
        lock(&self.shared.drawn).screen.typed();
    }

    /// Whether this client draws questions, so that its keys are never the answer to one with choices.
    pub fn draws_questions(&self, stream: &Arc<Stream>) -> bool {
        let mut drawn = lock(&self.shared.drawn);
        drawn
            .client(stream)
            .is_some_and(|client| client.draws.messages)
    }

    /// Whether it said that it ends now, and that nothing is lost with it.
    pub fn is_leaving(&self) -> bool {
        self.shared.is_leaving.load(Ordering::Relaxed)
    }

    /// The same for one that shows no file yet, so it has nothing to lose.
    pub fn leaves(&self) {
        self.shared.is_leaving.store(true, Ordering::Relaxed);
    }

    /// Whether its whole screen must be asked for this size now.
    pub fn asks_size(&self, size: (u16, u16)) -> bool {
        std::mem::replace(&mut *lock(&self.shared.asked), size) != size
    }

    /// The connection ends here, and Neovim can live.
    pub fn give_up(&self) {
        // When Neovim ended it, nobody is left to hear this.
        if matches!(*lock(&self.shared.open), Open::Live { .. }) {
            self.shared.end_streams(
                Reason::NoAnswer,
                "Kea lost its connection to this Neovim, which can still run, and tries again",
            );
        }
    }

    // ---- Clients ----

    pub fn has_client(&self, stream: &Arc<Stream>) -> bool {
        lock(&self.shared.drawn).client(stream).is_some()
    }

    /// Shows a pane to a client. The stream then asks for its first picture.
    pub fn show(
        &self,
        stream: Arc<Stream>,
        pane: PaneId,
        room: Option<EditorRoom>,
        draws: &[client::Draws],
    ) -> Viewed {
        let mut drawn = lock(&self.shared.drawn);
        drawn.clients.push(Client {
            stream: stream.clone(),
            pane,
            room,
            draws: Draws {
                command_line: draws.contains(&client::Draws::CommandLine),
                messages: draws.contains(&client::Draws::Messages),
            },
            has: Has::Nothing,
            clipboard: Gives::Asked,
            at: 0,
        });
        drop(drawn);
        stream.begin(Place(0), None);
        self.shared.look.notify_one();
        self.viewed()
    }

    pub fn viewed(&self) -> Viewed {
        Viewed(Arc::downgrade(&self.shared))
    }

    pub fn has_rows(&self, rows: Rows) {
        let mut drawn = lock(&self.shared.drawn);
        if std::mem::replace(&mut drawn.rows, rows) != rows && drawn.events.is_empty() {
            drawn.publish(&self.said.borrow(), &[]);
        }
        drop(drawn);
        self.look_again();
    }

    /// Whether the last input came from somebody else than the next one.
    pub fn changes_typist(&self, next: Option<&Arc<Stream>>) -> bool {
        let last = lock(&self.shared.drawn).typist.clone();
        last.as_ref().map(Weak::as_ptr) != next.map(Arc::as_ptr)
    }

    pub fn typed_by(&self, typist: Option<&Arc<Stream>>) {
        lock(&self.shared.drawn).typist = typist.map(Arc::downgrade);
    }

    /// What a client that comes now would get of a pane.
    pub fn picture(&self, pane: PaneId, waits: bool) -> io::Result<Follower> {
        let drawn = lock(&self.shared.drawn);
        let id = pane.0;
        let pane = Pane {
            waits,
            ..drawn.pane(&self.said.borrow(), pane)
        };
        let mut client = Follower::default();
        client.push(
            &View::new(
                id,
                Draws {
                    command_line: true,
                    messages: true,
                },
            )
            .picture(&drawn.screen, pane),
        )?;
        Ok(client)
    }

    /// Whether the last input came from a person, who can answer.
    pub fn has_person(&self) -> bool {
        self.shared.person().is_some()
    }

    /// Ends the streams of the panes that are gone.
    pub fn keep_only(&self, panes: &[PaneId]) {
        let gone = (lock(&self.shared.drawn).clients)
            .extract_if(.., |client| !panes.contains(&client.pane))
            .collect::<Vec<_>>();
        for client in gone {
            client
                .stream
                .end(Refusal::new(Reason::NoSuchPane, "the pane is gone"));
        }
    }

    /// Input went to Neovim, so it can wait for a key now, or not any more.
    pub fn look_again(&self) {
        self.shared.look.notify_one();
    }

    /// Tells the clients when Neovim waits for a key. It never ends.
    pub async fn watch_waits(&self) {
        loop {
            self.shared.look.notified().await;
            let rows = {
                let drawn = lock(&self.shared.drawn);
                if drawn.clients.is_empty() {
                    continue;
                }
                drawn.rows
            };
            let waits = match rows {
                Rows::Sent => self.waits().await,
                Rows::NotYet | Rows::Held => self.asks().await,
            };
            let Ok(waits) = waits else {
                continue;
            };
            let mut drawn = lock(&self.shared.drawn);
            if waits {
                // After `Ctrl+R`, Neovim runs nothing that is scheduled, so `editor.lua` cannot say it.
                drawn
                    .screen
                    .redraw(&[Value::Array(vec![TYPES.into(), Value::Array(vec![])])]);
            }
            if std::mem::replace(&mut drawn.waits, waits) != waits && drawn.events.is_empty() {
                drawn.publish(&self.said.borrow(), &[]);
            }
        }
    }

    /// Waits until it said something.
    pub async fn said_more(&self) {
        self.shared.said_more.notified().await;
    }

    /// Gives the clients the notes that came too soon after others. It never ends.
    pub async fn give_notes(&self) {
        loop {
            self.shared.late.notified().await;
            sleep(NOTES).await;
            let mut drawn = lock(&self.shared.drawn);
            if drawn.events.is_empty() && drawn.publish(&self.said.borrow(), &[]) {
                self.shared.late.notify_one();
            }
        }
    }

    /// Sends at once, and gives what waits for the answer. For one of the few requests that Neovim
    /// always does, or one that may wait for ever.
    pub fn send(
        &self,
        method: &str,
        params: Vec<Value>,
    ) -> impl Future<Output = Result<Value, Trouble>> + use<> {
        let (reply, answer) = oneshot::channel();
        if let Open::Live { last, waiting } = &mut *lock(&self.shared.open) {
            *last = last.wrapping_add(1);
            waiting.insert(*last, reply);
            // In the lock, so that the numbers go out in order.
            let _ = self.shared.out.send(rpc::request(*last, method, params));
        }
        async move { answer.await.unwrap_or(Err(Trouble::Gone)) }
    }

    pub fn tell(&self, method: &str, params: Vec<Value>) {
        let _ = self.shared.out.send(rpc::notice(method, params));
    }

    /// The same for one of the few requests that Neovim always does. Only one that is stuck, as in a
    /// loop without an end, does not answer in time. It can still do it later.
    pub async fn send_soon(&self, method: &str, params: Vec<Value>) -> Result<Value, Trouble> {
        let limit = match self.shared.is_silent.load(Ordering::Relaxed) {
            true => STILL_SILENT,
            false => SILENT,
        };
        let answer = timeout(limit, self.send(method, params)).await;
        answer.unwrap_or_else(|_| {
            self.shared.is_silent.store(true, Ordering::Relaxed);
            Err(Trouble::Silent)
        })
    }

    /// Whether Neovim waits for a key. Neovim 0.14 does requests while it shows a long message until
    /// Enter (the mode `r`), but draws no window then.
    pub async fn waits(&self) -> Result<bool, Trouble> {
        let mode = self.send_soon("nvim_get_mode", vec![]).await?;
        let name = field(&mode, "mode").and_then(Value::as_str);
        let message = name.is_some_and(|name| name.starts_with('r'));
        Ok(message || field(&mode, "blocking").and_then(Value::as_bool) == Some(true))
    }

    /// A key of a person comes next, for [`Nvim::moved`].
    pub fn begins_key(&self) {
        self.shared.ran.send_replace(false);
    }

    /// Waits until it ran the last key, or waits for the rest of a command, and then until what that began with the panes
    /// of Kea is done. A request would end a command that waits, so Neovim says it itself.
    pub async fn moved(&self) {
        let mut ran = self.shared.ran.subscribe();
        let waits = async {
            loop {
                sleep(BEGUN).await;
                if matches!(self.waits().await, Ok(true)) {
                    return;
                }
            }
        };
        tokio::select! {
            _ = ran.wait_for(|ran| *ran) => {}
            () = waits => {}
            // It is busy, and the next key can be the one that ends that.
            () = sleep(BUSY) => {}
        }
        let mut moves = self.shared.moves.subscribe();
        let _ = timeout(MOVE, moves.wait_for(|moves| *moves == 0)).await;
    }

    /// One of [`Quit::Opens`] and [`Quit::Calls`] is done.
    pub fn did_move(&self) {
        self.shared.moves.send_modify(|moves| *moves -= 1);
    }

    /// Whether it shows a message and waits for any key, to go on.
    pub async fn shows_message(&self) -> Result<bool, Trouble> {
        let mode = self.send_soon("nvim_get_mode", vec![]).await?;
        let name = field(&mode, "mode").and_then(Value::as_str);
        Ok(matches!(name, Some("r" | "rm")))
    }

    /// Whether it waits for one key that answers a question.
    pub async fn asks_key(&self) -> Result<bool, Trouble> {
        let mode = self.send_soon("nvim_get_mode", vec![]).await?;
        Ok(field(&mode, "mode").and_then(Value::as_str) == Some("r?"))
    }

    /// Whether its setup asks something: it waits for a key, or for a line (`input()`).
    pub async fn asks(&self) -> Result<bool, Trouble> {
        let mode = self.send_soon("nvim_get_mode", vec![]).await?;
        let name = field(&mode, "mode").and_then(Value::as_str);
        Ok(name.is_some_and(|name| name.starts_with('c')) || self.waits().await?)
    }

    /// Refuses while Neovim waits for a key.
    pub async fn is_free(&self) -> Result<(), Trouble> {
        match self.waits().await? {
            true => Err(Trouble::Waits),
            false => Ok(()),
        }
    }

    /// Asks for something that Neovim does only while it waits for no key, and never waits longer
    /// than Neovim may. Neovim runs the keys that it has first.
    pub async fn ask(&self, method: &str, params: Vec<Value>) -> Result<Value, Trouble> {
        self.is_free().await?;
        self.ask_now(method, params).await
    }

    /// The same without a look before it. So Neovim has the request in any case, and can still do it
    /// after [`Trouble::Waits`] and [`Trouble::Silent`].
    pub async fn ask_now(&self, method: &str, params: Vec<Value>) -> Result<Value, Trouble> {
        let answer = self.send(method, params);
        tokio::pin!(answer);
        let until = Instant::now() + SILENT;
        loop {
            tokio::select! {
                answer = &mut answer => return answer,
                () = sleep(LOOK) => {}
            }
            // A mapping or an autocommand can ask a question only now.
            if self.waits().await? {
                // It answers in the order of its work. So when this one is there now, it was done before Neovim waited,
                // as when a slow file is open and then its question comes.
                return tokio::select! {
                    biased;
                    answer = &mut answer => answer,
                    () = std::future::ready(()) => Err(Trouble::Waits),
                };
            }
            if Instant::now() > until {
                return Err(Trouble::Silent);
            }
        }
    }

    /// Calls a function of `editor.lua`.
    pub async fn lua(&self, name: &str, args: Vec<Value>) -> Result<Value, Trouble> {
        self.ask("nvim_exec_lua", lua(name, args)).await
    }
}

/// The parameters of `nvim_exec_lua` for a function of `editor.lua`.
pub fn lua(name: &str, args: Vec<Value>) -> Vec<Value> {
    let code = format!("return kea_editor.{name}(...)");
    vec![code.into(), Value::Array(args)]
}

impl Shared {
    fn moves(&self, quit: Quit) {
        self.moves.send_modify(|moves| *moves += 1);
        let _ = self.quits.send(quit);
    }

    fn hear(self: &Arc<Self>, message: Message, tell: &watch::Sender<Said>) {
        match message {
            Message::Answer { id, result } => {
                self.is_silent.store(false, Ordering::Relaxed);
                if let Open::Live { waiting, .. } = &mut *lock(&self.open)
                    && let Some(reply) = waiting.remove(&id)
                {
                    let _ = reply.send(result.map_err(Trouble::of));
                }
            }
            Message::Notice { name, args } if name == "redraw" => {
                let mut drawn = lock(&self.drawn);
                let is_whole = drawn.screen.redraw(&args);
                drawn.events.extend(args);
                // What it draws at its end is for nobody: the panes keep their picture until the next one draws. When it
                // stays after all, this goes out with the next picture.
                if is_whole && !self.is_leaving.load(Ordering::Relaxed) {
                    let events = std::mem::take(&mut drawn.events);
                    if drawn.publish(&tell.borrow(), &events) {
                        self.late.notify_one();
                    }
                    let ran = events.iter().filter_map(history);
                    for args in ran {
                        self.lua("messages_page", vec![args.clone()]);
                    }
                    if drawn.screen.has_output() && !std::mem::replace(&mut drawn.awaits_end, true)
                    {
                        self.lua("say_end", vec![]);
                    }
                    if !drawn.clients.is_empty() {
                        self.look.notify_one();
                    }
                }
            }
            Message::Notice { name, args } if name == "kea_panes" => {
                tell.send_replace(Some(args));
                let mut drawn = lock(&self.drawn);
                if drawn.events.is_empty() {
                    drawn.publish(&tell.borrow(), &[]);
                }
            }
            // It comes while Neovim draws, so a `flush` is behind it.
            Message::Notice { name, args } if name == FOLDS => {
                let event = Value::Array(vec![name.into(), args.into()]);
                let mut drawn = lock(&self.drawn);
                drawn.screen.redraw(std::slice::from_ref(&event));
                drawn.events.push(event);
            }
            Message::Notice { name, args }
                if [
                    TYPES, HISTORY, MATCHES, FILES, PROGRESS, SECRET, REFUSES, NOTE, OVER, CARD,
                    ABOUT, KEYS,
                ]
                .contains(&&name[..]) =>
            {
                let event = Value::Array(vec![name.into(), args.into()]);
                let mut drawn = lock(&self.drawn);
                drawn.screen.redraw(&[event]);
                if drawn.events.is_empty() && drawn.publish(&tell.borrow(), &[]) {
                    self.late.notify_one();
                }
            }
            // A client has the lines from before, so it gets what changed and not all of it.
            Message::Notice { name, args } if name == PAGE => {
                let event = Value::Array(vec![name.into(), args.into()]);
                let mut drawn = lock(&self.drawn);
                drawn.screen.redraw(std::slice::from_ref(&event));
                if !drawn.events.is_empty() {
                    drawn.events.push(event);
                } else if drawn.publish(&tell.borrow(), &[event]) {
                    self.late.notify_one();
                }
            }
            // The command that wrote something ended.
            Message::Notice { name, .. } if name == "kea_end" => {
                let mut drawn = lock(&self.drawn);
                drawn.awaits_end = false;
                if let Some(pieces) = drawn.screen.take_list() {
                    let pieces = pieces.into_iter();
                    let pieces = pieces
                        .map(|piece| Value::Array(vec![piece.text.into(), piece.group.into()]));
                    self.lua("page", vec![Value::Array(pieces.collect())]);
                } else if drawn.events.is_empty() && drawn.publish(&tell.borrow(), &[]) {
                    self.late.notify_one();
                }
            }
            Message::Notice { name, args } if name == "kea_quit" => {
                if let [pane, closes, drops] = args.as_slice()
                    && let Some(pane) = pane.as_u64()
                {
                    let _ = self.quits.send(Quit::Typed {
                        pane: PaneId(pane),
                        closes: match closes.as_str() {
                            Some("editors") => Closes::Editors,
                            Some("others") => Closes::Others,
                            Some("tab") => Closes::Tab,
                            _ => Closes::Pane,
                        },
                        drops: drops.as_bool() == Some(true),
                    });
                }
            }
            Message::Notice { name, args } if name == "kea_close" => {
                if let [panes, buffers, saves] = args.as_slice()
                    && let (Some(panes), Some(buffers)) = (panes.as_array(), buffers.as_array())
                {
                    let panes = panes.iter().filter_map(Value::as_u64).map(PaneId);
                    let _ = self.quits.send(Quit::Answered {
                        panes: panes.collect(),
                        buffers: buffers.iter().filter_map(Value::as_u64).collect(),
                        saves: saves.as_bool() == Some(true),
                    });
                }
            }
            Message::Notice { name, args } if name == "kea_opens" => {
                if let Some(opens) = editor::opens(&args) {
                    self.moves(Quit::Opens(opens));
                }
            }
            Message::Notice { name, .. } if name == "kea_ran" => drop(self.ran.send_replace(true)),
            Message::Notice { name, args } if name == "kea_calls" => {
                let call = args.first().and_then(Value::as_str);
                if let Some((command, args)) = call.and_then(|call| serde_json::from_str(call).ok())
                {
                    self.moves(Quit::Calls(command, args));
                }
            }
            Message::Notice { name, args } if name == "kea_leaves" => {
                let leaves = args.first().and_then(Value::as_bool) == Some(true);
                self.is_leaving.store(leaves, Ordering::Relaxed);
            }
            Message::Notice { name, args } if name == "kea_restart" => {
                let saves = args.iter().filter_map(|one| {
                    let [program, buffer] = one.as_array()?.as_slice() else {
                        return None;
                    };
                    Some((ProgramId(program.as_u64()?), buffer.as_u64()?))
                });
                let _ = self.quits.send(Quit::Restart(saves.collect()));
            }
            Message::Notice { name, args } if name == "kea_colours" => {
                let mut words = args.iter().filter_map(|one| Some(one.as_str()?.to_owned()));
                if let Some(language) = words.next() {
                    let _ = self.quits.send(Quit::Colours(language, words.collect()));
                }
            }
            // Only somebody who is there gets an offer.
            Message::Notice { name, args } if name == "kea_rests" => {
                if self.person().is_some() {
                    self.lua("colours_offer", args);
                }
            }
            // Always all of them, so none is missed.
            Message::Notice { name, args } if name == "kea_comments" => {
                drop(self.moved_comments.send_replace(args));
            }
            Message::Notice { name, args } if name == "kea_copy" => self.copied(&args),
            Message::Notice { name, .. } if name == "kea_list" => {
                if let Some(client) = self.person() {
                    let stream = client.id;
                    client.say(Event::WantsList { stream });
                }
            }
            Message::Notice { name, args } if name == "kea_link" => {
                if let (Some(client), Some(url)) =
                    (self.person(), args.first().and_then(Value::as_str))
                {
                    client.say(Event::OpensLink {
                        stream: client.id,
                        url: url.to_owned(),
                    });
                }
            }
            Message::Request { id, name, args } if name == "kea_paste" => {
                self.wants_paste(id, register(args.first()));
            }
            Message::Request { id, .. } => {
                let _ = self.out.send(rpc::answer(id, Value::Nil));
            }
            Message::Notice { .. } | Message::Other => {}
        }
    }

    /// Calls a function of `editor.lua` that gives nothing. Neovim does it when it waits for the next key.
    fn lua(&self, name: &str, args: Vec<Value>) {
        let _ = self.out.send(rpc::notice("nvim_exec_lua", lua(name, args)));
    }

    // ---- The clipboard ----

    /// Whose clipboard it is: the client that typed last. What a command types, such as one of an agent,
    /// must not read or change the clipboard of a person.
    fn person(&self) -> Option<Arc<Stream>> {
        let mut drawn = lock(&self.drawn);
        let typist = drawn.typist.as_ref()?.upgrade()?;
        drawn.client(&typist)?.room?;
        Some(typist)
    }

    fn copied(&self, args: &[Value]) {
        let text = match args.get(1) {
            Some(Value::String(text)) => String::from_utf8_lossy(text.as_bytes()).into_owned(),
            _ => return,
        };
        // `editor.lua` has said so to the person.
        if text.len() > MOST_COPIED {
            return;
        }
        if let Some(client) = self.person() {
            client.say(Event::Copied {
                stream: client.id,
                register: register(args.first()),
                text,
            });
        }
    }

    /// Neovim waits until it has an answer: a text, nil when nobody could be asked, or false when nobody
    /// answered.
    fn wants_paste(self: &Arc<Self>, id: u32, register: Register) {
        let Some(client) = self.person() else {
            let _ = self.out.send(rpc::answer(id, Value::Nil));
            return;
        };
        let gives = lock(&self.drawn)
            .client(&client)
            .map(|client| client.clipboard);
        if gives != Some(Gives::Asked) {
            let _ = self.out.send(rpc::answer(id, false.into()));
            return;
        }
        lock(&self.pastes).insert(id, client.clone());
        client.say(Event::PasteWanted {
            stream: client.id,
            paste: id.into(),
            register,
        });
        let shared = Arc::downgrade(self);
        tokio::spawn(async move {
            sleep(PASTE).await;
            if let Some(shared) = shared.upgrade()
                && let Some(stream) = lock(&shared.pastes).remove(&id)
            {
                if let Some(client) = lock(&shared.drawn).client(&stream) {
                    client.clipboard = Gives::Silent;
                }
                let _ = shared.out.send(rpc::answer(id, false.into()));
            }
        });
    }

    fn end(&self) {
        match self.is_leaving.load(Ordering::Relaxed) {
            true => self.end_streams(Reason::Restarting, "Neovim restarts"),
            false => self.end_streams(Reason::Ended, ENDED),
        }
    }

    fn end_streams(&self, reason: Reason, why: &str) {
        let clients = std::mem::take(&mut lock(&self.drawn).clients);
        for client in clients {
            client.stream.end(Refusal::new(reason, why));
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.end();
    }
}

/// The entries of `:messages`, when somebody asked for them.
fn history(event: &Value) -> Option<&Value> {
    let [name, call, ..] = event.as_array()?.as_slice() else {
        return None;
    };
    (name.as_str() == Some("msg_history_show")).then(|| call.as_array()?.first())?
}

fn register(name: Option<&Value>) -> Register {
    match name.and_then(Value::as_str) {
        Some("*") => Register::Selection,
        _ => Register::Clipboard,
    }
}

impl Drawn {
    /// What Kea knows of a pane. `said`: see [`Said`].
    fn pane(&self, said: &Said, pane: PaneId) -> Pane {
        let said = said.as_deref().unwrap_or_default();
        let panes = said.first().and_then(Value::as_array);
        let window = panes.into_iter().flatten().find_map(|entry| {
            let entry = entry.as_array()?;
            (entry.first()?.as_u64() == Some(pane.0)).then(|| entry.get(1)?.as_u64())?
        });
        Pane {
            // Without its rows it would look like an empty file.
            grid: window
                .filter(|_| self.rows == Rows::Sent)
                .and_then(|window| self.screen.id_of(window)),
            // Before the first pane is there, only a question of the setup can want keys.
            is_current: match said.get(1).and_then(Value::as_u64) {
                Some(current) => current == pane.0,
                None => true,
            },
            waits: self.waits || self.rows == Rows::Held,
            records: (said.get(2).and_then(Value::as_str))
                .and_then(|register| register.chars().next()),
        }
    }

    /// Gives each client what changed for it. `events`: those since the last time. `true`: some client gets its notes
    /// later.
    fn publish(&mut self, said: &Said, events: &[Value]) -> bool {
        let mut is_late = false;
        if let Some([panes, current, ..]) = said.as_deref()
            && let (Some(panes), Some(current)) = (panes.as_array(), current.as_u64())
        {
            let number = |entry: &Value| entry.as_array()?.first()?.as_u64();
            let panes: Vec<_> = panes.iter().filter_map(number).collect();
            self.screen.adopt(current, &panes);
        }
        let mut clients = std::mem::take(&mut self.clients);
        for client in &mut clients {
            let pane = self.pane(said, client.pane);
            match &mut client.has {
                Has::Nothing => {}
                Has::Wants => client.give_picture(&self.screen, pane),
                Has::Picture(view) => {
                    if let Some(bytes) = view.change(&self.screen, events, pane) {
                        let at = Place(client.at);
                        client.at += bytes.len() as u64;
                        client.stream.output(at, bytes);
                    }
                    is_late |= view.owes_notes();
                }
            }
        }
        self.clients = clients;
        is_late
    }

    fn client(&mut self, stream: &Arc<Stream>) -> Option<&mut Client> {
        let mut clients = self.clients.iter_mut();
        clients.find(|client| Arc::ptr_eq(&client.stream, stream))
    }

    /// The size that a pane must have now, and the area: of the client that used each last.
    fn room(&self, pane: PaneId) -> Option<EditorRoom> {
        let mut rooms = (self.clients.iter().rev())
            .filter_map(|client| Some((client.pane, client.room?)))
            .peekable();
        let area = rooms.peek()?.1.area;
        let (_, EditorRoom { size, .. }) = rooms.find(|(of, _)| *of == pane)?;
        Some(EditorRoom { size, area })
    }
}

impl Client {
    fn give_picture(&mut self, screen: &Screen, pane: Pane) {
        let mut view = View::new(self.pane.0, self.draws);
        let picture = view.picture(screen, pane);
        self.has = Has::Picture(Box::new(view));
        let cells = |n: usize| u16::try_from(n).ok().and_then(NonZeroU16::new);
        let grid = pane.grid.and_then(|id| screen.grid(id));
        let size = grid.and_then(|grid| {
            let (cols, rows) = (cells(grid.cols())?, cells(grid.rows().len())?);
            Some(Cells { cols, rows })
        });
        // It has no window yet.
        let one = NonZeroU16::MIN;
        let Cells { cols, rows } = size.unwrap_or(Cells {
            cols: one,
            rows: one,
        });
        let size = Size {
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
        };
        (self.stream).pictured(Place(self.at), size, false, &picture);
    }
}

/// The Neovim of a stream. It keeps no connection open.
#[derive(Clone)]
pub struct Viewed(Weak<Shared>);

impl Viewed {
    fn drawn<R>(&self, act: impl FnOnce(&mut Drawn) -> R) -> Option<R> {
        let shared = self.0.upgrade()?;
        let mut drawn = lock(&shared.drawn);
        Some(act(&mut drawn))
    }

    /// The stream needs a whole picture now.
    pub fn give_picture(&self, stream: &Arc<Stream>, said: &Said) {
        self.drawn(|drawn| {
            let is_whole = drawn.events.is_empty();
            if let Some(client) = drawn.client(stream) {
                client.has = Has::Wants;
                if is_whole {
                    drawn.publish(said, &[]);
                }
            }
        });
    }

    /// The client wants the whole picture again.
    pub fn again(&self, stream: &Arc<Stream>) {
        let at = self.drawn(|drawn| drawn.client(stream).map(|client| client.at));
        if let Some(at) = at.flatten() {
            stream.miss(Place(at));
        }
    }

    /// The client did something, or has a new room. Gives what the pane must have now.
    pub fn used(&self, stream: &Arc<Stream>, room: Option<EditorRoom>) -> Option<EditorRoom> {
        self.drawn(|drawn| {
            let at = (drawn.clients.iter()).position(|one| Arc::ptr_eq(&one.stream, stream))?;
            let mut client = drawn.clients.remove(at);
            if room.is_none() {
                client.clipboard = Gives::Asked;
            }
            client.room = room.or(client.room);
            let (pane, looks) = (client.pane, client.room.is_none());
            drawn.clients.push(client);
            // One that only looks changes nothing.
            if looks { None } else { drawn.room(pane) }
        })?
    }

    /// Gives what the pane must have without this client.
    pub fn leave(&self, stream: &Arc<Stream>) -> Option<EditorRoom> {
        self.drawn(|drawn| {
            let pane = drawn.client(stream)?.pane;
            (drawn.clients).retain(|client| !Arc::ptr_eq(&client.stream, stream));
            drawn.room(pane)
        })?
    }

    pub fn pasted(&self, stream: &Arc<Stream>, paste: u64, text: String) {
        let Some(shared) = self.0.upgrade() else {
            return;
        };
        let Ok(id) = u32::try_from(paste) else {
            return;
        };
        let mut pastes = lock(&shared.pastes);
        // Only the one that was asked.
        let is_asked = |asked: &Arc<Stream>| Arc::ptr_eq(asked, stream);
        if pastes.get(&id).is_some_and(is_asked) {
            pastes.remove(&id);
            let text = match text.len() > MOST_COPIED {
                true => String::new(),
                false => text,
            };
            let _ = shared.out.send(rpc::answer(id, text.into()));
        }
    }
}
