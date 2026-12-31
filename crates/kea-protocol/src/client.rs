//! What a client and a server say to each other, version 1.
//!
//! [`FromClient`] and [`FromServer`] are all frames of each direction. `docs/protocol.md` says what
//! each one means and why it is so.

use std::fmt;
use std::num::NonZeroU16;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::frame::{self, Frame, Malformed, TooLong};
use crate::hello::{self, MachineId, Versions};
use crate::rpc::{self, Message, Reason, Refused};
use crate::state::{
    Computer, FooterWord, Notification, PaneId, PaneStatus, PluginView, Position, Project,
    ProjectId, ProjectKey, Question, QuestionId, Seen, TabId, Task, There, Worker,
};
use crate::text::Text;
use crate::worker::{Exit, ProgramId, Size};

/// The versions of this build, for the link between a client and a server. Other links count
/// their own.
pub const VERSIONS: Versions = Versions::new(1, 1);

/// The longest text that can be the ID of a request, in bytes.
const MAX_ID: usize = 128;

/// The kinds of the frames with the bytes of a stream. They are not those of the other link, so that
/// a kind has one meaning.
const OUTPUT: u8 = 6;
const INPUT: u8 = 7;

/// The most bytes of one stream that may be on their way in one direction: sent, and not taken yet.
pub const WINDOW: u64 = 64 << 10;
/// Whoever takes bytes says so at the latest after so many.
pub const TELL_AFTER: u64 = 16 << 10;

/// A side that says [`Tell::Alive`] or [`Event::Alive`] does so after this time in which it had nothing
/// else to send.
pub const ALIVE_EVERY: Duration = Duration::from_secs(1);
/// After so many of these times without a single byte, the other side is gone.
pub const ALIVE_MISSED: u32 = 5;

/// What a pane of another machine may do here. Each level has all of those before it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Names, status, and messages.
    Message,
    /// Also the screen of a pane.
    Read,
    /// Everything: typing, starting, and ending. What a machine has when the person limited nothing.
    #[default]
    Control,
}

impl Level {
    /// As the settings have it.
    pub fn name(self) -> &'static str {
        match self {
            Level::Message => "message",
            Level::Read => "read",
            Level::Control => "control",
        }
    }
}

/// The number of a stream, chosen by the client. It counts for one connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StreamId(pub u64);

/// A size in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cells {
    pub cols: NonZeroU16,
    pub rows: NonZeroU16,
}

/// The room that a client has for an editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorRoom {
    /// Of the pane.
    pub size: Cells,
    /// Of the whole tab in the window. What Neovim places on its whole screen, such as a picker, stands
    /// over that.
    pub area: Cells,
}

/// A part of an editor that a client can draw from data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Draws {
    /// The command line and the search.
    CommandLine,
    /// What Neovim says, and each question.
    Messages,
    /// From a newer client.
    #[serde(other)]
    Unknown,
}

/// What a person can pick from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickSource {
    /// The files of a project, by a few letters of their names.
    Files,
    /// The lines of these files that have a text.
    Text,
    /// The rows that a program gave with its question.
    Question(QuestionId),
    /// The errors and warnings of the files that the editors of a project have open, and what the language servers told
    /// of others.
    Diagnostics,
    /// The files that differ from the last commit of Git.
    Changed,
    /// The same where this pane works: only those of its repository, when no folder of the project is in that one.
    ChangedAt(PaneId),
    /// The functions, types, and the like of a project, by its language servers.
    Symbols,
    /// Those of the file that the person sees, in its order.
    Outline,
    /// The comments of the project that wait to be sent.
    Comments,
    /// The quickfix list of the editor in this pane, or its location list when it showed that one last.
    List(PaneId),
    /// From a newer client.
    #[serde(other)]
    Unknown,
}

/// What the field of the picker has, and which rows its window shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    /// Chosen by the client, another one each time. [`Event::Picked`] repeats it.
    pub number: u64,
    pub text: String,
    /// The first row, from 0, and how many.
    pub first: u64,
    pub rows: u64,
}

/// The most rows that a window gets at once, and about the most bytes of them: like [`EARLIER_BYTES`], so that
/// nothing else waits long behind them.
pub const PICK_ROWS: u64 = 200;
pub const PICK_BYTES: usize = 64 << 10;

/// The most text to search for, in bytes. What is longer is cut there.
pub const PICK_TEXT: usize = 256;

/// The most text that goes to a clipboard or comes from one, in bytes.
pub const MOST_COPIED: usize = 1 << 20;

/// How a client names a pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PaneName {
    Id(PaneId),
    /// What a program has in `KEA_PANE`, or the name of a pane.
    Text(String),
}

/// The ID of a request, chosen by the client. The answer repeats it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(u64),
    Text(String),
}

impl rpc::Id for RequestId {
    const RULE: &str = "`id` is not a whole number from 0 on or a string of at most 128 bytes";

    fn read(id: &Value) -> Option<RequestId> {
        match id {
            Value::String(id) if id.len() <= MAX_ID => Some(RequestId::Text(id.clone())),
            _ => id.as_u64().map(RequestId::Number),
        }
    }
}

// ---- From the client ----

/// A frame from the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromClient {
    Hello(Hello),
    Request {
        id: RequestId,
        ask: Ask,
    },
    /// A message without an ID. It never gets an answer.
    Tell(Tell),
    /// For the program in the pane.
    Input(Piece),
    /// A kind that this version does not know.
    Unknown {
        kind: u8,
    },
}

/// The first frame of a client. The server answers with a [`hello::Hello`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub versions: Versions,
    #[serde(flatten)]
    pub role: Role,
    /// The version of the program, only to show it.
    pub build: String,
    /// It opened the socket of the server of its own machine. Without it, nobody knows where the program runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub here: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Role {
    App,
    CommandLine,
    /// The server of another machine.
    Server {
        machine: MachineId,
    },
    /// A role from a newer client. It gets a hello like any other, or it could not find out who
    /// is too old.
    #[serde(other)]
    Unknown,
}

/// Whether two names are of one host: what is before the first dot, without looking at capitals. macOS says
/// `Name.local` where Kea says `Name`.
pub fn same_host(one: &str, other: &str) -> bool {
    let first = |name: &str| name.split('.').next().unwrap_or_default().to_owned();
    first(one).eq_ignore_ascii_case(&first(other))
}

/// The connections between a server and those of other machines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connections {
    /// Those that it makes, to the machines of its settings.
    pub to: Vec<ToMachine>,
    /// The machines that made one to it, since it runs.
    pub from: Vec<FromMachine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToMachine {
    /// The name in the settings.
    pub name: String,
    /// Its Kea, once it was met.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineId>,
    pub link: MachineLink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FromMachine {
    pub machine: MachineId,
    /// The name that it says it has.
    pub host: String,
    pub link: MachineLink,
}

/// What became of the tries that [`Ask::Connect`] made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tries {
    pub machines: Vec<Tried>,
}

/// Of one machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tried {
    pub name: String,
    /// From here. None when the server does not stay connected to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<MachineLink>,
    /// From there. None when nothing ever came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<MachineLink>,
    /// So many clients from other computers were asked to let their server connect. Not known: from which ones.
    pub asked: usize,
}

/// The pause after a try that can have asked the person for their key, or that cannot help. The server and the window
/// both keep to it.
pub const QUIET_AFTER_REFUSAL: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MachineLink {
    /// The first try.
    Connecting,
    Connected {
        /// The address of the settings that the last connection went over. Only of one that this server made.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        over: Option<String>,
    },
    /// Lost, or not reached, since then: seconds since 1970.
    Away {
        since: u64,
        /// What the last try said, for each address. Only of a machine of the settings.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    /// `ssh` was not let in, and says why. Each try can ask the person for their key, so the next one is when
    /// another connection got through, when the list is asked for, or [`QUIET_AFTER_REFUSAL`] later.
    SignInRefused { why: String },
    /// The Kea there does not know this yet. Tried again as after a refused sign-in.
    TooOld,
    /// The entry of the settings leads to this Kea, and nothing is tried any more.
    Itself,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Ask {
    /// The client says that it runs in a pane of another machine. From then on it may do what the settings of this
    /// machine allow that one. Once for a connection. Answer: [`crate::worker::Done`].
    #[serde(rename = "connection.caller")]
    Caller(There),
    /// Answer: [`Commands`].
    /// A server lends this connection to the one that it called: that one can use it backwards, see [`Ask::Join`].
    /// It says which machine it is. Nothing else is asked on it. Answer: [`crate::worker::Done`].
    #[serde(rename = "connection.lend")]
    Lend(There),
    /// Takes a connection that the machine with this name or ID lent to this server. After the answer
    /// ([`crate::worker::Done`]), the bytes of this connection are those of that machine's server: a new
    /// connection to it, which begins with the hello.
    #[serde(rename = "connection.join")]
    Join {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<MachineId>,
    },
    /// Which machines are connected with this server. It also reads the machines of its settings again,
    /// and tries at once to reach those that are away. Answer: [`Connections`].
    #[serde(rename = "connection.list")]
    Connections {
        /// A client reached the machine with this name by itself, so only that one is tried.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reached: Option<String>,
    },
    /// How the connection to the machine of the settings with this name is. Unlike [`Ask::Connections`], it makes no
    /// try, so it can be asked again and again. Answer: [`Connections`], with this one in `to`, or nothing.
    #[serde(rename = "connection.peek")]
    Peek { name: String },
    /// Ends the pause before the next try to reach this machine, or all, and waits for what becomes of it. When it
    /// is not reached, the clients from other computers get [`Event::ConnectBack`]. Answer: [`Tries`].
    #[serde(rename = "connection.connect")]
    Connect {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    #[serde(rename = "commands.list")]
    ListCommands {},
    /// Answer: [`Command`].
    #[serde(rename = "commands.describe")]
    DescribeCommand { command: String },
    /// Answer: [`Called`].
    #[serde(rename = "commands.call")]
    CallCommand {
        command: String,
        #[serde(default)]
        args: Map<String, Value>,
    },
    /// Answer: [`crate::state::State`].
    #[serde(rename = "state.get")]
    GetState {},
    /// Sends an [`Event::Changed`] now, and then after each change. Answer:
    /// [`crate::worker::Done`].
    #[serde(rename = "events.subscribe")]
    Subscribe {
        /// What the client saw last. Without it, it gets everything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Position>,
    },
    /// The same with only the projects of the account, the work here for projects of the computer that asks, and what
    /// belongs to them. For a window that knows this machine only from the account: nothing says to it that there is
    /// another local project. An older server refuses it.
    #[serde(rename = "events.subscribe_account")]
    SubscribeAccount {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Position>,
    },
    /// Shows a terminal: a picture of its screen, and then its output. Answer:
    /// [`crate::worker::Done`].
    #[serde(rename = "stream.attach")]
    Attach {
        stream: StreamId,
        pane: PaneName,
        /// The size of the client. Without it, the client only looks, and never gives the size.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<Size>,
        /// The pane that the client runs in, which must not show itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    /// The rows of a terminal from before a picture of its stream, the newest first in parts. Answer:
    /// [`Earlier`].
    #[serde(rename = "stream.earlier")]
    Earlier {
        stream: StreamId,
        /// Which picture: the first [`Event::Screen`] of the stream is 1.
        picture: u64,
        /// Which part: 0 is right before the picture, and each other one right before the one with the number before.
        part: u64,
        /// The most rows that it wants now. More than [`EARLIER_ROWS`] count as so many.
        rows: u64,
    },
    /// A part of an image that a picture of this stream only names. Answer: [`ImagePiece`]. An older server refuses it,
    /// and names none.
    #[serde(rename = "stream.image")]
    Image {
        stream: StreamId,
        /// As the picture says it: 32 hexadecimal digits, made of the pixels.
        name: String,
        /// How many bytes of its PNG came already.
        from: u64,
    },
    /// A part of a file on the computer of the server, for a link that the window opens itself: an image, or a document
    /// for an app of the computer where the person sits. Answer: [`ImagePiece`]. An older server refuses it.
    #[serde(rename = "link.piece")]
    LinkPiece {
        /// The whole path.
        file: Text,
        /// How many bytes came already.
        from: u64,
    },
    /// Shows an editor: a picture of its pane, and then what changes, as Neovim's own events. It is a
    /// stream like that of a terminal. Answer: [`crate::worker::Done`].
    #[serde(rename = "editor.attach")]
    AttachEditor {
        stream: StreamId,
        pane: PaneName,
        /// Without it, the client only looks, and never gives the size.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        room: Option<EditorRoom>,
        /// What the client draws itself. For all else, the server writes rows as Neovim would.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        draws: Vec<Draws>,
    },
    /// Begins a search in the folders of a project, in the place of the one that this client had. It
    /// shows nothing before the first [`Tell::Query`]. Answer: [`crate::worker::Done`].
    #[serde(rename = "pick.open")]
    OpenPick {
        source: PickSource,
        /// Not for a question, which has its rows itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        /// Also hidden files, and those that `.gitignore` and its like name.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all: bool,
    },
    /// Begins to copy files of the client's machine to the server, for a terminal there. When all are there, the server
    /// pastes their paths, as `pane.drop` does. When the connection ends before that, nothing of them stays. Answer:
    /// [`DropId`].
    #[serde(rename = "drop.begin")]
    BeginDrop {
        pane: PaneName,
        /// The program that the person meant. When the pane has another one, nothing is copied or pasted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        program: Option<ProgramId>,
        files: Vec<DropFile>,
    },
    /// The next bytes of these files, one file right after the other. The client waits for the answer before it sends
    /// more. Answer: [`crate::worker::Done`]. That to the last bytes says that the paths are pasted.
    #[serde(rename = "drop.piece")]
    SendDrop {
        drop: u64,
        /// In Base64, at most [`DROP_PIECE`] before that.
        bytes: String,
    },
    /// A method from a newer client.
    #[serde(other)]
    Unknown,
}

/// The most bytes of the files of one drop together, and the most files.
pub const MOST_DROPPED: u64 = 100 << 20;
pub const MOST_DROPPED_FILES: usize = 100;
/// So many bytes come at once: a quarter of a second at 2 Mbit/s, for the keys that wait behind them.
pub const DROP_PIECE: usize = 64 << 10;

/// A file that comes to the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropFile {
    /// Without a folder. The server chooses where it goes.
    pub name: String,
    pub size: u64,
}

/// The number of a drop, chosen by the server. It counts for one connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropId {
    pub drop: u64,
}

/// The most rows in one [`Earlier`], and the most bytes of its output: a quarter of a second at 2 Mbit/s. So
/// nothing else waits long behind it.
pub const EARLIER_ROWS: u64 = 500;
pub const EARLIER_BYTES: usize = 64 << 10;

/// Rows of a terminal that are older than a picture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Earlier {
    /// The columns of the terminal now. The rows are as they are at this width.
    pub cols: NonZeroU16,
    /// How many there are. Fewer than wanted when they are too long, or when there are no more.
    pub rows: u64,
    /// As output for an empty terminal of this width, the oldest first.
    pub output: String,
    /// How many older ones the server has.
    pub more: u64,
    /// The line of the last one goes on in the row below it. An older server never says it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goes_on: bool,
}

/// So many bytes of an image come at once, for the same reason.
pub const IMAGE_PIECE: usize = 64 << 10;

/// The next bytes of the PNG of an image, or of the file of a link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagePiece {
    /// In Base64.
    pub bytes: String,
    /// How many come after them.
    pub more: u64,
}

/// A colour: red, green, and blue.
pub type Rgb = [u8; 3];

/// The look of a window, for the programs that ask their terminal for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    pub text: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// The 16 colours that programs name, in their order.
    pub palette: [Rgb; 16],
    /// Dark text on a light ground.
    pub light: bool,
}

/// What a client says without an answer. One for a stream that is over means nothing: the two can
/// meet on the way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Tell {
    /// The client has a new size.
    #[serde(rename = "stream.resize")]
    Resize { stream: StreamId, size: Size },
    /// The client has a new size for an editor.
    #[serde(rename = "editor.resize")]
    ResizeEditor { stream: StreamId, room: EditorRoom },
    /// What the clipboard has, for [`Event::PasteWanted`].
    #[serde(rename = "editor.pasted")]
    Pasted {
        stream: StreamId,
        paste: u64,
        /// Empty when it has no text, or the client does not give it.
        text: String,
    },
    /// The client wants the whole screen again.
    #[serde(rename = "stream.show")]
    Show { stream: StreamId },
    #[serde(rename = "stream.taken")]
    Taken {
        stream: StreamId,
        /// All output of the stream until now.
        bytes: u64,
    },
    #[serde(rename = "stream.detach")]
    Detach { stream: StreamId },
    /// Somebody typed or scrolled in the picker. Another text stops the search before it.
    #[serde(rename = "pick.query")]
    Query(Query),
    /// The picker is closed, and its search ends.
    #[serde(rename = "pick.close")]
    ClosePick {},
    /// The window looks like this, from now on. An older server skips it.
    #[serde(rename = "window.look")]
    Look(Look),
    /// The client is still there. From the first one on, the server says the same, and expects more.
    #[serde(rename = "connection.alive")]
    Alive {},
    /// The answer to [`Event::Begin`]: the last frame on a lent connection. Then it is a new connection to
    /// the server of the sender.
    #[serde(rename = "connection.begun")]
    Begun {},
    /// From a newer client, or it makes no sense. Skip it.
    #[serde(other)]
    Unknown,
}

// ---- From the server ----

/// A frame from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromServer {
    Hello(hello::Hello),
    /// A request is done. Only the request says what is in it.
    Answer {
        id: RequestId,
        result: Value,
    },
    Refused(Refused<RequestId>),
    Event(Event),
    /// From the terminal of a pane.
    Output(Piece),
    /// A kind that this version does not know. Skip it.
    Unknown {
        kind: u8,
    },
}

/// Bytes of a stream.
#[derive(Clone, PartialEq, Eq)]
pub struct Piece {
    pub stream: StreamId,
    pub bytes: Vec<u8>,
}

/// It can be a password, so it is never printed.
impl fmt::Debug for Piece {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bytes of {:?}", self.bytes.len(), self.stream)
    }
}

/// What the server says by itself, to a client that subscribed or attached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Event {
    #[serde(rename = "events.changed")]
    Changed(Box<Changed>),
    /// An empty terminal of this size begins here, in the place of all before.
    #[serde(rename = "stream.screen")]
    Screen {
        stream: StreamId,
        size: Size,
        /// So much of the output that comes next is the picture of the screen.
        bytes: u64,
        /// Some output is missing in it.
        lost: bool,
    },
    /// The output that comes now is for this size.
    #[serde(rename = "stream.size")]
    Size { stream: StreamId, size: Size },
    /// The program ended. What still has its terminal open can go on writing.
    #[serde(rename = "stream.ended")]
    Ended { stream: StreamId, exit: Exit },
    #[serde(rename = "stream.taken")]
    Taken {
        stream: StreamId,
        /// All input of the stream until now.
        bytes: u64,
    },
    /// Input that did not reach the program.
    #[serde(rename = "stream.input_dropped")]
    InputDropped {
        stream: StreamId,
        bytes: u64,
        reason: Reason,
    },
    /// Neovim copied this, so it goes to the clipboard of the person.
    #[serde(rename = "editor.copied")]
    Copied {
        stream: StreamId,
        register: Register,
        text: String,
    },
    /// Neovim waits for the clipboard of the person. Answer soon with [`Tell::Pasted`].
    #[serde(rename = "editor.paste_wanted")]
    PasteWanted {
        stream: StreamId,
        /// The answer repeats it.
        paste: u64,
        register: Register,
    },
    /// The person asked Neovim for its quickfix or location list: open a picker with [`PickSource::List`].
    #[serde(rename = "editor.list")]
    WantsList { stream: StreamId },
    /// The person opened this link in Neovim, and their browser is where the client is. It can be anything that a file
    /// has, so check it.
    #[serde(rename = "editor.link")]
    OpensLink { stream: StreamId, url: String },
    /// Nothing comes on this stream any more.
    #[serde(rename = "stream.over")]
    Over {
        stream: StreamId,
        reason: Reason,
        /// For a person.
        why: String,
    },
    /// The window of this client goes to this tab. The state with the tab can come later.
    #[serde(rename = "window.shows")]
    Shows { tab: TabId },
    /// The window of this client goes to this page: `board`, `settings`, or the name of a plugin. Without one, it goes
    /// back from the page that it shows. An older window skips it.
    #[serde(rename = "window.page")]
    Page {
        page: Option<String>,
        /// The page of a plugin switches to it, on whichever computer it is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    /// The window of this client does this with an image of a pane.
    #[serde(rename = "window.image")]
    ShowsImage(ImageStep),
    /// The window of this client opens this: an address, or the whole path of a file on the computer of the server. An older
    /// window skips it.
    #[serde(rename = "window.link")]
    Opens {
        target: String,
        /// Of a file. An older server does not say it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        is: Option<LinkIs>,
    },
    /// Only for a client that subscribed. It is a moment, so one that is not there then does not hear it later.
    #[serde(rename = "agent.turn")]
    Turn(Turn),
    /// The rows of a picker, in the place of those before. While a search runs, more can come.
    #[serde(rename = "pick.rows")]
    Picked(Picked),
    /// The server is still there.
    #[serde(rename = "connection.alive")]
    Alive {},
    /// Only for a client from another machine: somebody here wants a connection that the server of that machine lends.
    #[serde(rename = "connection.connect_back")]
    ConnectBack {},
    /// On a lent connection: somebody here uses it now. Answer: [`Tell::Begun`].
    #[serde(rename = "connection.begin")]
    Begin {
        /// So many more wait here for another one. An older server does not say it.
        #[serde(default)]
        waits: usize,
    },
    /// From a newer server. Skip it.
    #[serde(other)]
    Unknown,
}

/// What the file of a link is, by its first bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkIs {
    /// It opens in an editor, on the computer that has it.
    Text,
    /// One that the window can show.
    Image,
    Folder,
    /// All else, such as a PDF or a program.
    #[serde(other)]
    Other,
}

/// What a window does with the images of a pane, which it shows large, one at a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "does", rename_all = "snake_case")]
pub enum ImageStep {
    Open {
        pane: PaneId,
        /// As in [`Ask::Image`].
        image: String,
    },
    /// These are for the one that is open.
    Next,
    Previous,
    First,
    Last,
    Close,
    /// From a newer server. Skip it.
    #[serde(other)]
    Unknown,
}

/// An image that a program shows in its terminal, also one that scrolled away.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneImage {
    /// Its place among those of the pane, from 1. The oldest is the first.
    pub number: u64,
    /// As in [`Ask::Image`].
    pub image: String,
    /// In pixels, as the program sent it.
    pub width: u32,
    pub height: u32,
}

/// The agent in a pane ended a turn, or left its conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub pane: PaneId,
    /// Such as `claude`.
    pub agent: String,
    /// The agent's own ID of it.
    pub conversation: String,
    /// The agent's own file with it. It has the whole turn, but for an agent that writes later than 300 ms.
    pub file: Text,
    pub ended: TurnEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    /// The agent answered.
    Done,
    /// The person stopped it.
    Stopped,
    /// By an error, or the model refused.
    Failed,
    /// No turn: the agent left this conversation, for another one or because it ends.
    Left,
    /// From a newer server.
    #[serde(other)]
    Unknown,
}

/// What a [`Query`] found until now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picked {
    /// Of the query. Skip those of an older one.
    pub number: u64,
    pub state: PickState,
    /// All that was found, also what is not in `rows`.
    pub total: u64,
    /// Those that the query wanted, the best first. Fewer when there are no more, or they are very long.
    pub rows: Vec<PickRow>,
    /// Folders of the project that are not there, or that nobody may read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<Text>,
    /// One sentence for the person: what is not known, such as that no language server runs. So an empty list does not
    /// say that all is well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub says: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickState {
    /// More can come.
    Runs,
    /// This is all.
    Done,
    /// It stopped at a limit, so there can be more.
    Cut,
    /// It broke. Another query does not help, but a new search can.
    Failed,
}

/// A plugin that somebody added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// The names of the projects where it is off.
    #[serde(default)]
    pub off: Vec<String>,
    pub folder: Text,
    /// What it may do outside its folder, in words for a person.
    #[serde(default)]
    pub may: Vec<String>,
    /// What it says in the footer of the window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footer: Vec<FooterWord>,
    #[serde(flatten)]
    pub state: PluginState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PluginState {
    Starting {
        /// What it waits for, when that takes longer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Running,
    /// Its commands work. What it does by itself had an error, the last one.
    Faulty {
        why: String,
    },
    /// The newest version does not start, and the one before goes on.
    LastGood {
        why: String,
    },
    /// Nothing of it runs.
    Broken {
        why: String,
    },
}

/// Something to pick.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickRow {
    /// To show: the name of a file from its folder on, or a line without its indent. It is cut when it
    /// is long. A character that would move or hide others is `\u{fffd}`.
    pub text: String,
    /// The letters of `text` that matched: from the first to before the second, in characters, from 0.
    #[serde(default)]
    pub marks: Vec<(u32, u32)>,
    /// To show beside it: the file of a line, or what a program says about its row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// To open, or to show beside the list: a whole path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Text>,
    /// Where in the file. Both count from 1, the column in characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
    /// What it is: `error`, `warning`, `info`, or `hint`; `new`, `changed`, `deleted`, or `conflict`; or the kind of a
    /// symbol, such as `Function`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The symbol of the same list that has this one, such as the class of a method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
    // The rest is only in the rows that a program gives with a question, and in the lists of Neovim.
    /// Its place among them, from 1. The answer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<u64>,
    /// The one that the program would take, or where the list of Neovim is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recommended: bool,
    /// What the program gets for it, in place of `text`. A picker leaves this and `preview` out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// A text to show beside the list, when there is no file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// What the letters of a query are looked for in.
impl AsRef<str> for PickRow {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

/// The colours of a preview, by the names that Neovim has for them. A client has its own look for each.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Colours {
    pub highlights: Vec<Highlight>,
    /// The row, the first character, the one after the last, and the place in `highlights`, all from 0. A later one
    /// is on top.
    pub marks: Vec<(u32, u32, u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Highlight {
    pub name: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// Which clipboard a register of Neovim is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Register {
    /// `+`
    Clipboard,
    /// `*`: what is selected, on Linux. Elsewhere it is the clipboard.
    Selection,
}

/// What the state is now, for a client that has an older one. It says what is, not each step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    #[serde(flatten)]
    pub position: Position,
    /// Every project that exists, in order. Forget the others.
    pub projects: Vec<ProjectId>,
    /// The order of the sidebar, always whole: see [`crate::state::State::order`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<ProjectKey>,
    /// Those fixed to the top of the sidebar, always whole: see [`crate::state::State::top`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top: Vec<ProjectKey>,
    /// Those at the bottom of the sidebar, always whole: see [`crate::state::State::bottom`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bottom: Vec<ProjectKey>,
    /// The folded ones, always whole: see [`crate::state::State::folded`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded: Vec<ProjectKey>,
    /// The projects that are new or different, whole.
    pub changed: Vec<Project>,
    /// Every worker, always all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<Worker>,
    /// Every status, always all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub statuses: Vec<PaneStatus>,
    /// The editor that agents see, always whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<Box<Seen>>,
    /// The questions that wait for the person, always all of them, in their order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    /// Always all of them, the oldest first. `None`: they are as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications: Option<Vec<Notification>>,
    /// All of them, the oldest first, without their long texts. `None`: as before. They are many, and change seldom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<Vec<Task>>,
    /// What plugins say in the footer, always all of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footer: Vec<FooterWord>,
    /// The views of plugins, always all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<PluginView>,
    /// The other computers of the account, always all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub computers: Vec<Computer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commands {
    pub commands: Vec<Command>,
}

/// A command did what it says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Called {
    /// The state after it.
    pub revision: u64,
    /// Whether that state is on disk. When not, the server tries again by itself.
    pub saved: bool,
    /// The fields that its description names.
    pub result: Map<String, Value>,
    /// What a person should know, and what changes nothing of the result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
}

// ---- Commands ----

/// The description of a command. The command line is made from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// `group.verb`, such as `pane.split`.
    pub name: String,
    /// A second name for a person who types, such as `split`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
    pub about: String,
    /// A plugin says that this one changes something. Kea's own commands do not say it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changes: bool,
    /// The old name of another one. It goes on to work, and no help shows it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_old: bool,
    pub args: Vec<Field>,
    pub result: Vec<Field>,
}

impl Command {
    /// Whether it knows this word itself: as a choice, or as a key.
    pub fn knows(&self, word: &str, is_key: impl Fn(&str) -> bool) -> bool {
        self.args.iter().any(|field| match &field.kind {
            Kind::Choice(values) => values.iter().any(|value| value == word),
            Kind::Keys => is_key(word),
            _ => false,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub about: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub optional: bool,
    /// It is from before and goes on to work, and no help shows it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_old: bool,
}

/// What a value can be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    /// An absolute path on the machine of the server.
    Path,
    /// The ID of a project, or in an argument also its name.
    Project,
    /// The ID of a tab.
    Tab,
    /// The ID of a pane, or in an argument also its name, or what a program has in `KEA_PANE`.
    Pane,
    /// A number above 0 and up to 100, in steps of 0.01.
    Percent,
    /// A whole number from 0 on.
    Number,
    /// True or false. A person types only its name, for true.
    Flag,
    /// One of these texts.
    Choice(Vec<String>),
    /// A project of the state, with its tabs and panes.
    WholeProject,
    /// A worker of the state.
    WholeWorker,
    /// A pane whose program says what it does: [`crate::state::Agent`].
    WholeAgent,
    /// A command and its arguments: a list of texts that need not be UTF-8.
    Program,
    /// The environment of a program: pairs of name and value. A command line gives its own.
    Environment,
    /// A row of a picker: [`PickRow`].
    PickRow,
    /// A comment on lines of a file: [`crate::state::Comment`].
    Comment,
    /// A message between agents: [`crate::state::Message`].
    Message,
    /// Something for the person: [`crate::state::Notified`].
    Notification,
    /// What the person can do about it: [`crate::state::Action`]. Somebody types `label = command`.
    Action,
    /// A piece of work: [`crate::state::Task`].
    Task,
    /// A text in the thread of a task: [`crate::state::Entry`].
    Entry,
    /// A saved conversation: [`crate::conversation::Saved`].
    Conversation,
    /// An image in a terminal: [`PaneImage`].
    Image,
    /// A process that the system has: `pid`, `group`, `name`.
    Process,
    /// The whole picture of an editor: its windows that float, the messages, the highlights, and the
    /// cursor.
    EditorPicture,
    /// What a person sees in an editor: [`crate::state::EditorView`].
    EditorView,
    /// A question of an editor: [`crate::state::Asked`].
    Asked,
    /// What language servers found in files: [`crate::state::Diagnosis`].
    Diagnosis,
    /// Places in files: [`crate::state::Places`].
    Places,
    /// A plugin with its state: [`Plugin`].
    Plugin,
    /// The colours of a preview: [`Colours`].
    Colours,
    /// Lines of a file, as one text. For a person, they are the whole result.
    Lines,
    /// Rows of a terminal: a list of texts. For a person, they are the whole result.
    Rows,
    /// Keys to press, one word for each: `enter`, `ctrl+c`, `a`.
    Keys,
    /// How a program ended, as in the state. A command line ends in the same way.
    Exit,
    List(Box<Kind>),
    /// A type from a newer server, as it came. Only what has this type cannot be used.
    #[serde(untagged)]
    Unknown(Value),
}

// ---- Bytes ----

impl Hello {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        frame::encode_json(hello::KIND, self)
    }
}

impl Ask {
    pub fn encode(&self, id: &RequestId) -> Result<Vec<u8>, TooLong> {
        rpc::encode_call(Some(id.clone()), self)
    }
}

impl Tell {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        rpc::encode_call(None::<RequestId>, self)
    }
}

pub fn encode_input(stream: StreamId, bytes: &[u8]) -> Result<Vec<u8>, TooLong> {
    frame::encode(INPUT, &[&stream.0.to_be_bytes(), bytes])
}

pub fn encode_output(stream: StreamId, bytes: &[u8]) -> Result<Vec<u8>, TooLong> {
    frame::encode(OUTPUT, &[&stream.0.to_be_bytes(), bytes])
}

fn read_piece(content: &[u8]) -> Result<Piece, Malformed<RequestId>> {
    let Some((stream, bytes)) = content.split_first_chunk() else {
        return Err(Malformed::new("a frame of a stream without its number").with_id(None));
    };
    Ok(Piece {
        stream: StreamId(u64::from_be_bytes(*stream)),
        bytes: bytes.to_vec(),
    })
}

impl Event {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        rpc::encode_call(None::<RequestId>, self)
    }
}

/// The answer to a request that is done.
pub fn encode_answer(id: &RequestId, result: &impl Serialize) -> Result<Vec<u8>, TooLong> {
    rpc::encode_result(id.clone(), result)
}

/// Reads the result of an answer, when it is known what was asked.
pub fn read_result<T: DeserializeOwned>(result: Value) -> Result<T, Malformed> {
    rpc::read_value(result)
}

fn read_hello<T: DeserializeOwned>(content: &[u8]) -> Result<T, Malformed<RequestId>> {
    frame::decode_json(content).map_err(|malformed| malformed.with_id(None))
}

impl FromClient {
    pub fn decode(frame: Frame) -> Result<FromClient, Malformed<RequestId>> {
        let Frame { kind, content } = frame;
        Ok(match kind {
            hello::KIND => FromClient::Hello(read_hello(content)?),
            rpc::KIND => match rpc::decode(content)? {
                Message::Request { id, call } => FromClient::Request {
                    ask: call.read(Some(id.clone()))?,
                    id,
                },
                Message::Notification(call) => {
                    FromClient::Tell(call.read(None::<RequestId>).unwrap_or(Tell::Unknown))
                }
                // Without its ID, which is not one of a request of the client.
                Message::Result { .. } | Message::Refused(_) => {
                    let malformed = Malformed::new("a server asks nothing, so it gets no answer");
                    return Err(malformed.with_id(None));
                }
            },
            INPUT => FromClient::Input(read_piece(content)?),
            kind => FromClient::Unknown { kind },
        })
    }
}

impl FromServer {
    pub fn decode(frame: Frame) -> Result<FromServer, Malformed<RequestId>> {
        let Frame { kind, content } = frame;
        Ok(match kind {
            hello::KIND => FromServer::Hello(read_hello(content)?),
            rpc::KIND => match rpc::decode(content)? {
                Message::Notification(call) => FromServer::Event(call.read(None::<RequestId>)?),
                Message::Result { id, result } => FromServer::Answer { id, result },
                Message::Refused(refused) => FromServer::Refused(refused),
                // Without its ID, which is not one of a request of the client.
                Message::Request { .. } => {
                    let malformed = Malformed::new("a server has no requests");
                    return Err(malformed.with_id(None));
                }
            },
            OUTPUT => FromServer::Output(read_piece(content)?),
            kind => FromServer::Unknown { kind },
        })
    }
}
