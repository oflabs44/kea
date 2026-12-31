//! The commands of the server itself.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::slice;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use kea_protocol::agent::Harness;
use kea_protocol::client::{
    self, Colours, EARLIER_ROWS, Earlier, EditorRoom, IMAGE_PIECE, ImagePiece, ImageStep, Level,
    PICK_TEXT, PaneImage, PaneName, PickRow, PickState, Query,
};
use kea_protocol::frame::MAX_JSON;
use kea_protocol::rpc::{Cause, Reason};
use kea_protocol::state::{
    After, Agent, Asked, Content, Context, Direction, EditorView, Holds, Label, Layout, Life,
    Owner, Pane, PaneId, Place, PluginView, Project, ProjectId, RemoteControl, ScreenState,
    Section, Selection, Stage, Status, TabId, Terminal, Worker, WorkerId, WorkerState,
};
use kea_protocol::text::{Environment, Text};
use kea_protocol::worker::{Ask, Exit, Process, Processes, ProgramId, Size, Start};
use kea_term::Wrapped;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::Begun;
use crate::claude::{self, Claude};
use crate::core::{Core, Draft, Phase};
use crate::deaths::Event;
use crate::editor::{About, NotOpen, Passage, Unsaved, Which};
use crate::ending::{Outcome, Wish};
use crate::engine::Begins;
use crate::far;
use crate::hears::{HeardFolders, Hears};
use crate::launch::{self, Lingering, Way};
use crate::link::{Link, Trouble};
use crate::links;
use crate::login::State;
use crate::messages::Caller;
use crate::model::{
    Closed, GoesTo, LEAD, Linked, Model, NewPlace, PaneRef, Percent, ProjectRef, Refusal, Runs,
    Side, Sizing, Toward, refuse,
};
use crate::notes;
use crate::nvim::Nvim;
use crate::pick::given::{Given, What};
use crate::pick::preview::Preview;
use crate::pick::{self, Pick};
use crate::registry::{
    Answer, Argument, EditorPicture, Folders, Keys, Lines, NewLabel, Object, ProjectKeys, Registry,
    Rows, Time, choices, fields, folded, is_key,
};
use crate::restart::{self, No, restart};
use crate::resume::{self, Again, Kept};
use crate::streams::{Source, Stream};
use crate::{
    archive, cloud, comments, conversations, dropped, editor, ending, engine, environment, file,
    guests, messages, notify, opening, orchestrator, plugin, questions, remote_control, removal,
    review, servers, setup, shell, tasks,
};

pub fn all() -> Registry {
    let mut all = Registry::default();
    all.add_work(
        "project.new",
        "Make a project, with a small folder for its goal, decisions, and notes",
        project_new,
    );
    all.add_work(
        "project.notes",
        "Give the small folder of a project, and make it for one that has none",
        project_notes,
    );
    all.add_work(
        "project.open",
        "Go to the project that has a folder, or make one with the name of the folder. It has a tab then: \
         a new one starts its orchestrator there, `claude`",
        project_open,
    );
    all.add(
        "project.list",
        "Show every project, or with `--archived` only those that are put away",
        project_list,
    );
    all.add_wait(
        "project.show",
        "Show a project with its goal, folders, tabs, and panes",
        project_show,
    );
    all.add("project.rename", "Rename a project", project_rename);
    all.add(
        "project.move",
        "Give a project another place in the sidebar: before or after another one, to the top of the list, or fixed. \
         Fixed to the top, it stands above all others. Fixed to the bottom, it is one row, and comes up while an agent of \
         it works. With a key as `kea events` has it in `top`, `order`, or `bottom`, also one of another computer. It is \
         for the window of this computer, and `project list` has the same order",
        project_move,
    );
    all.add(
        "project.fold",
        "Fold a project in the sidebar, so that it is one row, or open it again. It stays so after a new start. It is \
         for the window of this computer, with a key as for `project move`",
        project_fold,
    );
    all.add_work(
        "project.remove",
        "Delete a project with all that Kea keeps for it, on all your computers and in your Cloudflare account: tasks, \
         README, notes, all else in its small folder, and saved conversations. Nothing brings it back. The folders that \
         were added to it, their repositories, and the own files of the agents stay. Without `--delete-all-data`, it changes nothing and says what would go. To only \
         put a project away: `kea project archive`",
        project_remove,
    );
    archive::add(&mut all);
    all.add("folder.add", "Add a folder to a project", folder_add);
    all.add(
        "folder.remove",
        "Take a folder out of a project. It stays on the disk, and panes in it stay open",
        folder_remove,
    );
    all.add_work("tab.new", "Open a tab with one pane", tab_new);
    all.add("tab.rename", "Rename a tab", tab_rename);
    all.add_work(
        "tab.close",
        "Close a tab. Panes where nothing runs end, and the others are hidden and go on. With `busy end`, they end too",
        tab_close,
    );
    all.add_work(
        "tab.focus",
        "Show a tab in the window where the person typed last. Without a tab or a word, the one of the pane",
        tab_focus,
    );
    all.add_wait(
        "page.show",
        "Show a page in the window where the person typed last: `board`, `settings`, or the page of a plugin, by the name \
         of the plugin. 'kea plugin list' has the plugins",
        page_show,
    );
    all.add_wait(
        "page.close",
        "Close the page that this window shows, whichever it is. Its tab comes back",
        page_close,
    );
    all.add_work("pane.split", "Open a pane beside another one", pane_split);
    all.short("pane.split", "split");
    all.add(
        "pane.rename",
        "Give a pane a name. Each command that takes a pane takes its name too. An empty name takes it away",
        pane_rename,
    );
    all.add_work(
        "pane.start",
        "Start a program in a pane that is empty, or whose program ended. When it does not start, the \
         pane stays as it was",
        pane_start,
    );
    all.add_wait(
        "pane.again",
        "Say how the program of a pane goes on, also of one that runs: the whole command, for an agent with its \
         conversation, and with a sign for each character that would hide something. `pane start --again` starts it \
         when the program was lost",
        pane_again,
    );
    all.add_work(
        "pane.edit",
        "Open a file in an editor, in a new pane beside another one. The editor is your Neovim with \
         your setup, one for each folder of the project. A file that does not exist is a new one",
        pane_edit,
    );
    all.short("pane.edit", "edit");
    all.add_work(
        "pane.close",
        "Close a pane. It ends when nothing runs in it, or else it is hidden and goes on. So is an \
         editor with text that is not saved. A tab goes with its last pane",
        pane_close,
    );
    all.add(
        "pane.hide",
        "Take a pane out of its tab. What runs in it goes on. A tab goes with its last pane",
        pane_hide,
    );
    all.add(
        "pane.show",
        "Bring a hidden pane back to where it was, or beside another pane",
        pane_show,
    );
    all.add_work(
        "pane.end",
        "End a pane and all that runs in it, also a hidden one. Programs get a hang-up, and after 5 \
         seconds they are killed, also those with `nohup`. To keep them, close or hide the pane. An \
         editor with text that is not saved is refused",
        pane_end,
    );
    all.add(
        "pane.focus",
        "Give a pane the keys that a person types into its tab, in every window that shows it. With `to`, the one \
         there gets them. At the edge of the tab nothing changes",
        pane_focus,
    );
    all.add(
        "pane.swap",
        "Let a pane change places with another one of its tab. The keys stay in the same pane",
        pane_swap,
    );
    all.add(
        "pane.move",
        "Move a pane to the edge of its tab, over the whole side",
        pane_move,
    );
    all.add(
        "pane.even",
        "Give all panes of the tab the same space, as far as its splits let them",
        pane_even,
    );
    all.add(
        "pane.resize",
        "Make a pane larger on one side, or larger or smaller on the side that has a border",
        pane_resize,
    );
    all.add_work(
        "pane.capture",
        "Print the screen of a terminal or an editor, as text",
        pane_capture,
    );
    all.short("pane.capture", "capture");
    all.add_work(
        "image.list",
        "Show the images that the program of a pane put into its terminal, the oldest first. Also those that scrolled \
         away, as long as the terminal has them",
        image_list,
    );
    all.add_work(
        "image.open",
        "Show an image of a pane large, over the window where the person typed last. Without a number, the newest one. \
         With `to`, the open view goes to another one of the same pane",
        image_open,
    );
    all.add_work(
        "image.close",
        "Close the large image in the window where the person typed last",
        image_close,
    );
    all.add_work(
        "editor.show",
        "What the person sees in an editor: the file, the cursor, the lines in view, and the selection with its text",
        editor_show,
    );
    all.add_work(
        "editor.read",
        "Print the text of an editor as it is now, also what is not saved",
        editor_read,
    );
    all.add_wait(
        "pick.files",
        "Find files of a project by a few letters of their names, the best first, also with a typing error. \
         A space is between two words that must both be there. `'word` is exact, `^` and `$` are the start \
         and the end, and `!word` leaves out. `''` gives all, the open ones first",
        pick_files,
    );
    all.add_wait(
        "pick.text",
        "Find the lines with a text in the files of a project, in the order of `pick files`. Small letters \
         also find large ones",
        pick_text,
    );
    all.add_wait(
        "pick.diagnostics",
        "Show the errors and warnings of a project, the worst first, for the files that its editors have open. It waits \
         for the language servers. `says` is there when they did not look at all of these files",
        pick_diagnostics,
    );
    all.add_wait(
        "pick.symbols",
        "Find functions, types, and the like of a project by a few letters of their names, with the language servers of \
         its editors",
        pick_symbols,
    );
    all.add_wait(
        "pick.outline",
        "Show the functions, types, and the like of the file that the person sees, in its order",
        pick_outline,
    );
    all.add_wait(
        "pick.changed",
        "Show the files of a project that differ from the last commit of Git",
        pick_changed,
    );
    all.add_wait(
        "pick.list",
        "Show the quickfix list of an editor, or its location list when it showed that one last",
        pick_list,
    );
    all.add_wait(
        "pick.folders",
        "Show the folders in a folder, such as to open one as a project",
        pick_folders,
    );
    all.add_wait(
        "pick.preview",
        "Print a file around a line, as the picker shows it beside its list. It opens nothing",
        pick_preview,
    );
    all.add_wait(
        "pick.colours",
        "Give the colours of the lines that `pick preview` prints, by the names of Neovim's highlights. An editor of that \
         folder makes them, and none is started: without one, or while it is busy, there are none",
        pick_colours,
    );
    all.add_work(
        "editor.mention",
        "Write the file and the lines that the person sees into the prompt of an agent, such as \
         `@/srv/shop/cart.rs#L15-22`. It presses no Enter",
        editor_mention,
    );
    all.add_work(
        "editor.page",
        "Show a Markdown file as a page to read, or its source again. Without `--to`, it goes to the other one of the \
         two. A key that changes the text goes back to the source",
        editor_page,
    );
    all.add_work(
        "editor.colours",
        "Offer the person the finer colours for the language of the file in an editor: a parser, from \
         the network. Only they can take it, and this does not wait for that. With a tool that is missing, it says which",
        editor_colours,
    );
    all.add_work(
        "editor.bring",
        "Show a text in an editor that is open in its Neovim, but in no pane, such as one that is not saved",
        editor_bring,
    );
    all.add_work(
        "editor.hints",
        "Show what the language servers say in the middle of the code, such as types and names of arguments, or take \
         it away. It counts for all editors of the same Neovim. Without `--to`, it goes to the other one of the two",
        editor_hints,
    );
    cloud::add(&mut all);
    servers::add(&mut all);
    claude::add(&mut all);
    conversations::add(&mut all);
    questions::add(&mut all);
    comments::add(&mut all);
    review::add(&mut all);
    messages::add(&mut all);
    opening::add(&mut all);
    dropped::add(&mut all);
    links::add(&mut all);
    notify::add(&mut all);
    tasks::add(&mut all);
    orchestrator::add(&mut all);
    remote_control::add(&mut all);
    plugin::add_to(&mut all);
    all.add_work(
        "editor.answer",
        "Answer the question that an editor asks. Questions are for the person, so do this only when they want it. \
         `pane press escape` leaves a question",
        editor_answer,
    );
    all.add_work(
        "editor.messages",
        "Print what an editor said: the list of `:messages`, the newest at the end. \
         `notify list` has the errors and warnings of all editors",
        editor_messages,
    );
    all.add_work(
        "editor.setup",
        "Open the setup of Kea's Neovim, its `init.lua`, in an editor: in one that the tab has for it, or else beside \
         the pane. `editor restart` makes a change count",
        editor_setup,
    );
    all.add_work(
        "editor.restart",
        "Restart the Neovim of a pane, or every one without a pane, so that a change of its setup counts. The panes, \
         files, and cursors come back. With text that is not saved, or in the middle of a command or a question, it \
         is refused and nothing restarts",
        editor_restart,
    );
    all.add_work(
        "pane.send",
        "Paste text into a terminal or an editor, as if somebody did it there. `--enter` presses Enter after it. \
         `-` as the text reads it from the standard input, without the end of its last line, so add `--enter` when the program waits for one. For other keys: `pane press`",
        pane_send,
    );
    all.add_work(
        "pane.press",
        "Press keys in a terminal or an editor, one after the other: `enter`, `ctrl+c`, `shift+tab`, `up`, `f5`, \
         `a`",
        pane_press,
    );
    all.add_wait(
        "pane.wait",
        "Wait until the program of a pane ends, and say how. The command line ends as the program \
         did: with its code, or 128 and the number of the signal. 124: the time was over. 125: Kea \
         could not wait, or nobody saw the end",
        pane_wait,
    );
    all.short("pane.wait", "wait");
    all.add_work(
        "pane.reset",
        "Start an empty screen for a terminal, from now on. What runs in it goes on. This also \
         brings back a screen that the server switched off",
        pane_reset,
    );
    all.add_work(
        "pane.set-size",
        "Set the size of a terminal or an editor, in columns and rows. Its program is told",
        pane_set_size,
    );
    all.add_work(
        "agent.list",
        "Show each pane whose program says what it does (OSC 7501), such as Claude Code: idle, \
         working, blocked, done, or error",
        agent_list,
    );
    all.short("agent.list", "agents");
    all.add(
        "agent.model",
        "For the link in an agent: says which model it uses now",
        agent_model,
    );
    all.add(
        "agent.context",
        "For the link in an agent: says how full its conversation is now",
        agent_context,
    );
    all.add(
        "worker.list",
        "Show the processes that hold the programs of the projects",
        worker_list,
    );
    all.add_work(
        "worker.end",
        "End a worker that no project has, and all its programs. They get 5 seconds, as with \
         `pane end`",
        worker_end,
    );
    all.add_work(
        "server.show",
        "Show how this server runs, and what keeps the programs",
        server_show,
    );
    all.add_work(
        "server.stop",
        "Stop this server. All programs go on, and the next server finds them",
        server_stop,
    );
    all
}

/// How workers start here.
enum WorkersAre {
    Systemd,
    Launchd,
    Session,
    Unknown,
}

/// The environment that programs get.
enum EnvironmentIs {
    NotRead,
    Login,
    Own,
}

/// What `pane.close` did.
enum PaneClosed {
    Ended,
    Hidden,
    /// Nothing closed, and somebody has to be asked again.
    Kept,
}

/// What becomes of what still runs in a pane that closes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// It goes on in a hidden pane, also an agent that rests.
    Hide,
    /// Nothing closes then. An agent that rests ends.
    Ask,
    End,
}

/// What becomes of what is open in a project that somebody removes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StillOpen {
    Ask,
    End,
}

/// What becomes of text in an editor that is not saved.
enum UnsavedText {
    Save,
    Drop,
}

/// Another one of a row: a tab of the project, or an image of a pane.
enum Beside {
    Next,
    Previous,
    First,
    Last,
}

/// Why the agent of a new project does not run.
enum AgentFailed {
    /// The machine does not have the program.
    Missing,
    Other,
}

/// The live link of Claude Code.
enum ClaudeLink {
    On,
    Off,
    Failed,
}

choices! {
    Reads { Page = "page", Source = "source" }
    Switch { On = "on", Off = "off" }
    Direction { Right = "right", Left = "left", Up = "up", Down = "down" }
    Toward {
        Left = "left", Right = "right", Up = "up", Down = "down", Next = "next", Previous = "previous",
        First = "first", Last = "last", Before = "before",
    }
    Sizing {
        Right = "right", Left = "left", Up = "up", Down = "down",
        Taller = "taller", Shorter = "shorter", Wider = "wider", Narrower = "narrower",
    }
    Beside { Next = "next", Previous = "previous", First = "first", Last = "last" }
    AgentFailed { Missing = "missing", Other = "other" }
    ClaudeLink { On = "on", Off = "off", Failed = "failed" }
    App { Terminal = "terminal", Empty = "empty" }
    UnsavedText { Save = "save", Drop = "drop" }
    Busy { Hide = "hide", Ask = "ask", End = "end" }
    StillOpen { Ask = "ask", End = "end" }
    PreviewOf { Lines = "lines", Binary = "binary" }
    PaneClosed { Ended = "ended", Hidden = "hidden", Kept = "kept" }
    Begun { ByHand = "by_hand", Systemd = "systemd", Launchd = "launchd", Session = "session" }
    WorkersAre { Systemd = "systemd", Launchd = "launchd", Session = "session", Unknown = "unknown" }
    Lingering { On = "on", Off = "off", NotNeeded = "not_needed", Unknown = "unknown" }
    EnvironmentIs { NotRead = "not_read", Login = "login", Own = "own" }
}

fields! {
    struct Nothing {}

    struct ProjectNew {
        /// Its name. No other project has it, and it is not only digits
        name: String,
        /// What it is for, for its README. `-` reads it from the standard input
        goal: Option<String>,
        /// A folder of its code, which is there. It can come more than once
        folder: Folders,
        /// Only on this computer. Without it, the project is in your Cloudflare account, and so on all your computers: its small folder is a Git repository there, and Kea keeps it the same on each
        local: Option<bool>,
        /// The orchestrator, which starts in a first tab: in the first `folder`, or else in the small folder. When it ends, the shell of the user goes on there. Without it: `claude`
        agent: Option<Harness>,
        /// The model of `agent`, as its own `--model` takes it: such as `opus` for Claude, or `provider/id` for Pi. Without it: its own default
        model: Option<String>,
        /// The person can follow the orchestrator from their phone: its remote control is on from each start. Only Claude Code has it. An agent may ask for it only when the person asked for it. 'project remote-control' changes it later
        remote_control: Option<bool>,
    }

    struct NewProject {
        /// The new project
        project: ProjectId,
        /// Its small folder, with README.md for the goal, decisions, and notes. No code goes there
        notes_folder: Text,
        /// The tab of the agent
        tab: Option<TabId>,
        /// The pane of the agent
        pane: Option<PaneId>,
        /// The agent did not start: `missing` when the machine does not have it. The project is there all the same, and `pane` is empty: `kea pane start` fills it
        agent_failed: Option<AgentFailed>,
        /// Why it did not start
        why: Option<String>,
    }

    struct ProjectNotes {
        /// The project
        project: ProjectRef,
    }

    struct NotesFolder {
        /// Its small folder
        notes_folder: Text,
    }

    struct ProjectOpen {
        /// The folder. The server does not check that it exists
        folder: Text,
    }

    struct OpenedProject {
        /// The first project with this folder, or a new one, which starts its orchestrator, `claude`, in its first tab. When another project has the name of the folder, it gets a number: `shop 2`
        project: ProjectId,
        /// Its first tab
        tab: TabId,
        /// The pane of the orchestrator of a new project
        pane: Option<PaneId>,
        /// The agent did not start: `missing` when the machine does not have it. The project is there all the same, and `pane` is empty: `kea pane start` fills it
        agent_failed: Option<AgentFailed>,
        /// Why it did not start
        why: Option<String>,
    }

    struct ProjectList {
        /// Only those that are archived. Without it, all others
        archived: Option<bool>,
    }

    struct Projects {
        /// Every project, in order
        projects: Vec<Project>,
    }

    struct ProjectShow {
        /// The project
        project: ProjectRef,
    }

    struct ShownProject {
        /// The project, with everything in it
        project: Project,
        /// What it is for, as its README says now
        goal: Option<String>,
    }

    struct ProjectRename {
        /// The project
        project: ProjectRef,
        /// Its new name
        name: String,
    }

    struct ProjectMove {
        /// The project
        project: ProjectRef,
        /// The one that comes after it then
        before: Option<ProjectRef>,
        /// The one that comes before it then
        after: Option<ProjectRef>,
        /// To the top of the list, below those that are fixed to the top. One that is fixed is not any more
        top: Option<bool>,
        /// Fixed to the top of the sidebar: it stays above all others. Beside a project of the list, or with `top`, it is not fixed any more
        fixed_top: Option<bool>,
        /// Fixed to the bottom of the sidebar. Beside a project of the list, or with `top`, it comes back up
        bottom: Option<bool>,
        /// For the window: the keys of all projects that it shows, in their order
        among: ProjectKeys,
    }

    struct ProjectFold {
        /// The project
        project: ProjectRef,
        /// It is open again
        off: Option<bool>,
        /// For the window: the keys of all projects that it shows
        among: ProjectKeys,
    }

    struct ProjectRemove {
        /// The project
        project: ProjectRef,
        /// Delete it: its tasks with all that was said in them, its README, notes, and all else in its small folder, its saved conversations, and all of it in your Cloudflare account and on your other computers. Nothing brings it back. The folders that were added to it stay. Without it, nothing changes
        delete_all_data: Option<bool>,
        /// What becomes of what is open in it. `end`: all its panes end, also the hidden ones, its open tasks are cancelled, and it goes. `ask`: nothing changes, and the result says what is in the way, and what would go. Without it, such a project is refused
        open: Option<StillOpen>,
        /// With `end`: the buffers with text that is not saved and that goes too, from the result of `ask`. When there are more, nothing changes, and the result has them all
        buffers: Option<Vec<u64>>,
        /// With `end`: the panes that somebody knows of, from the result of `ask`. When there are more, nothing changes
        panes: Option<Vec<PaneId>>,
        /// With `end`: those of them that somebody knows to be busy, from `busy` of that result. When another one is, nothing changes
        seen: Option<Vec<PaneId>>,
    }

    struct RemovedProject {
        /// Nothing changed, and the project has these panes
        panes: Option<Vec<PaneId>>,
        /// These of them do something or have text that is not saved. Not there: the project is gone
        busy: Option<Vec<PaneId>>,
        /// What each of them does, such as `runs npm`
        why: Option<Vec<String>>,
        /// The files with text that is not saved. An empty one has no name
        files: Option<Vec<String>>,
        /// Their buffers
        buffers: Option<Vec<u64>>,
        /// With `ask`: what would be deleted, one line for each
        goes: Option<Vec<String>>,
        /// With `ask`: the files in its small folder that are not Markdown and would go too, such as `57 other files in ~/kea/shop`. It is in `goes` too, and counts what this computer has
        others: Option<String>,
        /// With `ask`: what looks like a part of it and would stay, with the reason
        stays: Option<Vec<String>>,
        /// It is gone here, and not yet in your Cloudflare account or on another computer. Kea goes on by itself
        waits: Option<String>,
    }

    struct FolderAdd {
        /// The project
        project: ProjectRef,
        /// The folder. The server does not check that it exists
        folder: Text,
    }

    struct FolderRemove {
        /// The project
        project: ProjectRef,
        /// The folder
        folder: Text,
    }

    struct TabNew {
        /// The project of the tab. Without it: the one of `from`. For a pane of another machine: a place for its own
        project: Option<ProjectRef>,
        /// A pane of the project. In a pane of Kea, it is that one
        from: Option<PaneRef>,
        /// The name of the tab
        name: Option<String>,
        /// The name of the pane in it. No other pane of the project has it
        pane_name: Option<Label>,
        /// The folder of its pane. Without it: the first folder of the project, or else the home folder of the server
        folder: Option<Text>,
        /// What the pane has: a terminal with a program, or nothing yet. Without it: a terminal
        app: Option<App>,
        /// Show the view of this plugin in the pane. 'kea guide plugin' says how a plugin gets one
        view: Option<String>,
        /// The program and its arguments, after `--`. Without it: the shell of the user
        program: Option<Vec<Text>>,
        /// A variable for the program, on top of the login environment: `NAME` with the value that it has here, or `NAME=VALUE`. It can come more than once. `TERM`, `KEA_…`, and others of the terminal are refused
        env: Option<Environment>,
        /// The number of a task that the pane in it does. It has it before the program starts, which reads it with `kea task read`
        task: Option<u64>,
    }

    struct NewTab {
        /// The new tab
        tab: TabId,
        /// The pane in it
        pane: PaneId,
    }

    struct TabRename {
        /// The tab
        tab: TabId,
        /// Its new name. Other tabs can have the same
        name: String,
    }

    struct TabClose {
        /// The tab
        tab: TabId,
        /// What becomes of what still runs, as for `pane close`. Text that is not saved never goes: with it, `ask` and `end` close nothing
        busy: Option<Busy>,
    }

    struct TabFocus {
        /// The tab
        tab: Option<TabId>,
        /// Another tab of the project, seen from the one of `from`. After the last one comes the first
        to: Option<Beside>,
        /// So many tabs further. With `first`: which one, from 1
        count: Option<u64>,
        /// A pane of the tab where `to` begins. In a pane of Kea, it is that one
        from: Option<PaneRef>,
    }

    struct PageShow {
        /// `board`, `settings`, or the name of a plugin with a page
        page: String,
        /// Switch the page of a plugin to this name, on whichever connected computer it is. Only the person does this
        account: Option<String>,
    }

    struct ClosedTab {
        /// The panes that ended
        ended: Vec<PaneId>,
        /// The panes that are hidden now, because something runs in them
        hidden: Vec<PaneId>,
        /// With `ask` or `end`: nothing closed, because of these panes
        busy: Option<Vec<PaneId>>,
        /// What each of them does, such as `runs npm`
        why: Option<Vec<String>>,
    }

    struct PaneSplit {
        /// The pane that gives half of its space
        pane: PaneRef,
        /// The name of the new pane. No other pane of the project has it
        name: Option<Label>,
        /// Where the new pane goes. Without it: right
        direction: Option<Direction>,
        /// The folder of the new pane. Without it: the one of the pane that is split
        folder: Option<Text>,
        /// What the pane has: a terminal with a program, or nothing yet. Without it: a terminal
        app: Option<App>,
        /// Show the view of this plugin in the pane. 'kea guide plugin' says how a plugin gets one
        view: Option<String>,
        /// The program and its arguments, after `--`. Without it: the shell of the user
        program: Option<Vec<Text>>,
        /// A variable for the program, on top of the login environment: `NAME` with the value that it has here, or `NAME=VALUE`. It can come more than once. `TERM`, `KEA_…`, and others of the terminal are refused
        env: Option<Environment>,
        /// The number of a task that the new pane does. It has it before the program starts, which reads it with `kea task read`
        task: Option<u64>,
    }

    struct NewPane {
        /// The new pane
        pane: PaneId,
    }

    struct PaneRename {
        /// The pane
        pane: PaneRef,
        /// Its new name, of at most 40 characters and not only digits. No other pane of the project has it
        name: NewLabel,
    }

    struct AgentModel {
        /// The pane of the agent
        pane: PaneRef,
        /// The model as a person knows it, such as Opus 5.6, of at most 40 characters. An empty text takes it away
        model: String,
    }

    struct AgentContext {
        /// The pane of the agent
        pane: PaneRef,
        /// How many tokens its conversation has. Without this and `window`: nobody knows it now, such as in a new conversation
        tokens: Option<u64>,
        /// How many tokens fit
        window: Option<u64>,
    }

    struct PaneStart {
        /// The pane: an empty one, or one whose program ended. What that one wrote stays above the new one
        pane: PaneRef,
        /// Show the view of this plugin in the pane. 'kea guide plugin' says how a plugin gets one
        view: Option<String>,
        /// The program and its arguments, after `--`. Without it: the shell of the user
        program: Option<Vec<Text>>,
        /// A variable for the program, on top of the login environment: `NAME` with the value that it has here, or `NAME=VALUE`. It can come more than once. `TERM`, `KEA_…`, and others of the terminal are refused
        env: Option<Environment>,
        /// When the program ends, the shell of the user goes on in the pane, without `env`. For a program that a person uses, because the pane then does not keep how it ended
        shell_after: Option<bool>,
        /// Start what ran there once more, when it was lost with a restart: an agent with its conversation, when it said how. `pane again` shows the command first. Without anything known: the shell of the user
        again: Option<bool>,
    }

    struct PaneAgain {
        /// The pane. Its program runs, ended, or was lost
        pane: PaneRef,
    }

    struct WhatAgain {
        /// The command, as one would type it in a shell. Without it: nobody knows, and the shell of the user starts
        command: Option<String>,
        /// An option of the agent that Kea does not know. With it, `command` does not name its conversation
        unknown: Option<String>,
    }

    struct PaneEdit {
        /// The pane that gives half of its space
        pane: PaneRef,
        /// The file
        file: Text,
        /// The line where the cursor goes, from 1
        line: Option<u64>,
        /// The character of that line where the cursor goes, from 1
        column: Option<u64>,
        /// The name of the new pane. No other pane of the project has it
        name: Option<Label>,
        /// Where the new pane goes. Without it: right
        direction: Option<Direction>,
        /// Make no new pane when this tab has one for it: `pane` itself when it is empty, or else the editor pane of the same folder of the project that had the keys last. What that one showed stays open in its Neovim. A person can be typing there, so an agent does this only when they want it
        reuse: Option<bool>,
        /// The row of `pick list` that this is. The list goes there, so `:cnext` goes on after it
        row: Option<u64>,
    }

    struct PaneClose {
        /// The pane
        pane: PaneRef,
        /// What becomes of text in an editor that is not saved: `save` it, or `drop` it. Without this, the pane is hidden and keeps it
        unsaved: Option<UnsavedText>,
        /// The buffers that `unsaved` is about, from the question that it answers. When there are more, nothing closes, and the result has them all. Without it: what the pane shows, and with more it is refused
        buffers: Option<Vec<u64>>,
        /// More panes that close with this one, from the same question
        with: Option<Vec<PaneId>>,
        /// What becomes of what still runs. `hide`, also without this: it goes on, hidden. `end`: it ends. `ask`: nothing closes then, and the result says what runs. With `ask`, an agent that rests and has no open task ends. With `ask` and `end`, the pane can be hidden already
        busy: Option<Busy>,
        /// With `end`, after a question: the panes that somebody knows to be busy, from `busy` of the result. When another one is, nothing closes, and the result says it
        seen: Option<Vec<PaneId>>,
    }

    struct ClosedPane {
        /// What became of the pane. `kept`: nothing closed, because something runs, or more text is not saved than `buffers` has. Ask again, with the other fields
        closed: PaneClosed,
        /// The panes to close
        panes: Option<Vec<PaneId>>,
        /// The files with text that is not saved. An empty one has no name
        files: Option<Vec<String>>,
        /// Their buffers
        buffers: Option<Vec<u64>>,
        /// With `ask` or `end`: the panes that are in the way
        busy: Option<Vec<PaneId>>,
        /// What each of them does, such as `runs npm`
        why: Option<Vec<String>>,
    }

    struct PaneHide {
        /// The pane
        pane: PaneRef,
    }

    struct PaneFocus {
        /// The pane
        pane: PaneRef,
        /// Another pane of its tab gets the keys: the one on this side, or in the order of the layout, or the one that had them before
        to: Option<Toward>,
        /// So many panes further. With `first`: which one, from 1
        count: Option<u64>,
    }

    struct PaneSwap {
        /// The pane
        pane: PaneRef,
        /// The other one, as for `pane focus`
        to: Toward,
    }

    struct PaneMove {
        /// The pane
        pane: PaneRef,
        /// The edge
        to: Direction,
    }

    struct PaneEven {
        /// A pane of the tab
        pane: PaneRef,
    }

    struct PaneShow {
        /// The hidden pane
        pane: PaneRef,
        /// A pane of the same project, which gives half of its space. Without it: where the pane was, or a new tab when that tab is gone
        beside: Option<PaneRef>,
        /// On which side of `beside`. Without it: right
        direction: Option<Direction>,
    }

    struct ShownPane {
        /// The tab that the pane is in now
        tab: TabId,
    }

    struct PaneEnd {
        /// The pane
        pane: PaneRef,
    }

    struct EndedPane {
        /// Processes of its program that the system could not end
        left: Vec<Process>,
    }

    struct Agents {
        /// Each pane whose program has a status: `project` and its `name`, `tab` (not there when the pane is hidden), `pane` and its `pane_name` when it has one, `state`, `kind` (what a blocked one waits for: permission, question, or auth), `app` (which program it is, such as claude-code, not there when it did not say), `context` (how full its conversation is: `tokens`, `window`, and `percent`, not there when nobody knows), and `since` (seconds since 1970, not there when nobody knows)
        agents: Vec<Agent>,
    }

    struct Workers {
        /// Each worker, and those of its programs that no pane has
        workers: Vec<Worker>,
    }

    struct WorkerEnd {
        /// The ID of the worker, from `worker list`
        worker: WorkerId,
    }

    struct EndedWorker {
        /// Processes of its programs that the system could not end
        left: Vec<Process>,
    }

    struct ShownServer {
        /// Its version
        build: String,
        /// Its process ID
        process: String,
        /// Its profile
        profile: String,
        /// The folder with its state, and `server.log` when it started by itself
        folder: Text,
        /// The settings file that it reads, with the variables for every pane. It need not be there
        settings: Text,
        /// How it was started: with `kea serve`, or by itself as a service of systemd, with a job of launchd, or as a process in a session of its own
        begun: Begun,
        /// How the workers start: as services of systemd, with jobs of launchd, or as processes in sessions of their own
        workers: WorkersAre,
        /// Why neither systemd nor launchd starts them
        workers_why: Option<String>,
        /// Whether programs go on after you log out. When it is off: `loginctl enable-linger`
        lingering: Lingering,
        /// What programs get: the environment of the login shell, which is read when the server starts, or the server's own until that works
        environment: EnvironmentIs,
        /// Why it is the server's own
        why: Option<String>,
        /// Whether a Claude Code in a pane sees your selection live (`claude.link` in the settings)
        claude: ClaudeLink,
        /// Why it does not work
        claude_why: Option<String>,
    }

    struct PaneResize {
        /// The pane
        pane: PaneRef,
        /// The side where it grows: the nearest border there moves. Or `taller`, `shorter`, `wider`, or `narrower`
        direction: Sizing,
        /// How far, in percent of the split that the border is in, such as 5 or 2.5, and with the four words, of the tab. It stops when 1 percent is left behind the border
        by: Percent,
    }

    struct Resized {
        /// How far the border moved, in percent. Less than `by` when it stopped early
        moved: Percent,
    }
}

fields! {
    struct EditorShow {
        /// The editor pane. Without it: the one with a file that somebody opened or went to last
        pane: Option<PaneRef>,
        /// Your own pane: without `pane`, the editor is one of the same project
        from: Option<PaneRef>,
    }

    struct ShownEditor {
        /// What the person sees. Not there when no editor with a file is open
        editor: Option<EditorView>,
    }

    struct EditorMention {
        /// The pane of the agent. Without it: the agent that the person typed to last, or the only one
        pane: Option<PaneRef>,
    }

    struct Mentioned {
        /// The pane of the agent
        pane: PaneId,
        /// What is in its prompt now
        text: String,
    }

    struct EditorPage {
        /// The editor pane
        pane: PaneRef,
        /// The page to read, or the source. Without it: the other one of the two
        to: Option<Reads>,
    }

    struct EditorColours {
        /// The editor pane
        pane: PaneRef,
        /// Get them now. Only for the window, when the person took the offer
        get: Option<bool>,
        /// The number of the text in its Neovim. Without it: the one that the pane shows
        buffer: Option<u64>,
    }

    struct EditorBring {
        /// The editor pane
        pane: PaneRef,
        /// The number of the text in its Neovim
        buffer: u64,
    }

    struct EditorHints {
        /// The editor pane
        pane: PaneRef,
        /// Without it: the other one of the two
        to: Option<Switch>,
    }

    struct HasHints {
        /// Whether they show now
        hints: bool,
    }

    struct IsPage {
        /// Whether the pane shows the page now
        page: bool,
    }

    struct EditorRead {
        /// The editor pane. Without it and without `file`: the one of `editor show`
        pane: Option<PaneRef>,
        /// Your own pane: without `pane`, the editor is one of the same project
        from: Option<PaneRef>,
        /// A file that an editor has open, also when no pane shows it now
        file: Option<Text>,
        /// The first line, from 1. Without it: 1
        first: Option<u64>,
        /// The last line. Without it: the last one of the text
        last: Option<u64>,
    }

    struct ReadText {
        /// The lines, as the editor has them now
        text: Lines,
        /// The file. Not there when the pane shows something else, such as a help page: `editor show` says what
        file: Option<Text>,
        /// It has text that is not saved
        unsaved: bool,
        /// The first line that is here, from 1
        first: u64,
        /// The last line that is here
        last: u64,
        /// How many lines the whole text has
        lines: u64,
        /// The text was too long, and ends before the lines do that you asked for
        cut: bool,
    }

    struct PaneCapture {
        /// The pane. It can be hidden, and its program can have ended
        pane: PaneRef,
        /// Also so many rows from before the screen. The server keeps about 10,000
        lines: Option<u64>,
        /// Join the rows of a line that was too long for one
        unwrap: Option<bool>,
        /// Only for an editor: also all that its window draws from: each floating window and where it stands, the messages, the cursor, what gets the keys, and the meaning of each highlight
        layers: Option<bool>,
        /// Only for a view: a file for a PNG of it, also when no window shows it. `kea` writes it where it runs, and replaces only a PNG. Else the answer has it in `png`
        picture: Option<String>,
        /// Of the picture: `light`, `dark`, or the name of a theme. Without it, that of the settings
        theme: Option<String>,
        /// Of the picture, in points: how wide the pane is. Without it, 640
        width: Option<u64>,
        /// Of the picture, in points. Without it, as high as the view is, at most 3000
        height: Option<u64>,
        /// For the picture, in the place of what the plugin keeps, as JSON
        state: Option<String>,
    }

    struct ImageList {
        /// The pane
        pane: PaneRef,
    }

    struct Images {
        /// Each image: its `number`, `image` (its name, made of its pixels), `width`, and `height` in pixels, as the program sent it
        images: Vec<PaneImage>,
        /// Those of the conversation in the pane, as large as its agent has them, also of those that the terminal lost. Empty without a conversation that Kea can read
        larger: Vec<PaneImage>,
    }

    struct ImageOpen {
        /// The pane. It shows in a tab
        pane: PaneRef,
        /// Which one, as in `image list`
        number: Option<u64>,
        /// Another one, seen from the one that is open. At an end nothing changes
        to: Option<Beside>,
    }

    struct Captured {
        /// The rows before the screen, the oldest first. While a full-screen program runs, those of the normal screen that it covers
        lines: Rows,
        /// The screen, from top to bottom
        screen: Rows,
        /// The columns of the terminal
        cols: u64,
        /// The rows of the terminal
        rows: u64,
        /// The row of the cursor, from 1. Not there when the program hides it
        cursor_row: Option<u64>,
        /// The column of the cursor, from 1
        cursor_col: Option<u64>,
        /// The title that the program gave
        title: Option<String>,
        /// Whether a full-screen program, such as an editor, has the screen
        alternate: bool,
        /// Whether some output never came to the server, so that the text can be wrong
        lost: bool,
        /// How many of the oldest rows had no place in the answer
        left_out: u64,
        /// Why `lines` is empty although there can be some: the full-screen program is in the middle of a very long sequence
        lines_hidden: Option<bool>,
        /// The mode of an editor, such as `normal` or `insert`
        mode: Option<String>,
        /// There when the file of an editor has text that is not saved
        unsaved: Option<bool>,
        /// What is typed so far in the command line of an editor, such as `:w`, or in its search, or a question and its answer. It is not in `screen`
        command_line: Option<String>,
        /// The question that the editor asks the person, and what one can choose. `editor answer` answers it
        question: Option<Asked>,
        /// What the editor shows while it waits for a key, such as a question. When this is there, the screen can be an old one. Without rows, Kea has no picture yet
        waits: Option<Rows>,
        /// All that a window draws an editor from, when `layers` asks for it
        layers: Option<EditorPicture>,
        /// The PNG that `picture` asked for, in base64
        png: Option<String>,
    }
}

fields! {
    struct PickIn {
        /// What to look for, at most 256 bytes on one line
        query: String,
        /// The project to look in
        project: Option<ProjectRef>,
        /// A folder to look in, in place of a project
        folder: Option<Text>,
        /// A pane of the project. Without a project or folder either, in a pane of Kea: that pane
        pane: Option<PaneRef>,
        /// Also hidden files, and those that `.gitignore` and its like name. Never `.git`
        all: Option<bool>,
        /// The most rows, up to 1000. Without it: 50
        limit: Option<u64>,
    }

    struct NamedIn {
        /// A few letters of the name
        query: String,
        /// The project
        project: Option<ProjectRef>,
        /// A pane of the project. Without a project, in a pane of Kea: that pane
        pane: Option<PaneRef>,
        /// The most rows, up to 1000. Without it: 50
        limit: Option<u64>,
    }

    struct KnownIn {
        /// Only those with these letters
        query: Option<String>,
        /// The project
        project: Option<ProjectRef>,
        /// A pane of the project. Without a project, in a pane of Kea: that pane
        pane: Option<PaneRef>,
        /// The most rows, up to 1000. Without it: 50
        limit: Option<u64>,
    }

    struct PickedRows {
        /// The best first. `file`: the whole path. `text`: its name from the folder on, or the line without its indent, cut to 300 characters around the first match. `marks`: which characters of `text` matched, each from and to before, from 0. For a line also `line` and `column`, from 1, and `detail`: the name of the file
        rows: Vec<PickRow>,
        /// How many there are, also those that are not in `rows`
        total: u64,
        /// It stopped at a limit: 10 seconds, 500,000 files, or 5,000 lines. So there can be more
        cut: bool,
        /// What is not known. When this is there, an empty list does not mean that all is well
        says: Option<String>,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Switch {
    On,
    Off,
}

/// How an editor shows a Markdown file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reads {
    Page,
    Source,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewOf {
    Lines,
    Binary,
}

fields! {
    struct FoldersIn {
        /// The folder to look in, as a whole path. Without it: the home folder of the server
        folder: Option<Text>,
        /// Also those with a dot at the front
        all: Option<bool>,
    }

    struct FoundFolders {
        /// The whole path of the folder that they are in
        folder: Text,
        /// The folders, by their names, and links to folders. `text`: its name. `file`: its whole path
        rows: Vec<PickRow>,
        /// There can be more: it stopped at a limit (5,000 folders, 1 second), or a link leads to a disk that does not answer
        cut: bool,
    }

    struct PreviewIn {
        /// The file, as a whole path
        file: Text,
        /// The line in the middle, from 1. Without it: the start of the file
        line: Option<u64>,
    }

    struct Previewed {
        /// `binary`: there is nothing to read in it, and no `rows`
        is: PreviewOf,
        /// The number of the first row
        first: u64,
        /// At most 80 lines, each cut to 240 characters
        rows: Rows,
    }

    struct Coloured {
        /// `highlights`, and `marks`: row, first character, the one after the last, highlight, all from 0
        colours: Colours,
    }
}

/// A disk that needs longer does not answer.
const READS: Duration = Duration::from_secs(2);

/// The most rows of one command, and about their most bytes, below what a message can have.
const MOST_PICKED: u64 = 1000;
const PICKED_BYTES: usize = 2 << 20;

/// Longer than the limits of a search. Only a disk that does not answer takes this long.
const PICKS: Duration = Duration::from_secs(25);

fields! {
    struct PaneReset {
        /// The pane. It can be hidden
        pane: PaneRef,
    }

    struct PaneSetSize {
        /// The pane. It can be hidden
        pane: PaneRef,
        /// The columns, from 1 to 1000
        cols: u64,
        /// The rows, from 1 to 500
        rows: u64,
    }
}

/// The largest size of a terminal, far above real ones: 500 by 150 is already a very large window.
/// Up to here, no call of the library takes a second, and 10,000 of each would need 1 GB. A picture
/// for the worker has room for about 390,000 cells that all have other 24-bit colours for text and
/// background, so a screen of the largest size full of them has none.
const MOST_COLS: u16 = 1000;
const MOST_ROWS: u16 = 500;

/// The wish is on disk before the screen is new, so that no server reads the old output again.
async fn pane_reset(core: Arc<Core>, args: PaneReset) -> Result<Answer<Nothing>, Refusal> {
    let (worker, program, before) = core.act(|draft| {
        let (worker, program, before) = program(&draft.model, &args.pane)?;
        draft.model.screen(&worker, program, Event::Reset);
        Ok((worker, program, before))
    })?;
    core.settled().await;
    let link = core.link(&worker).ok_or(Trouble::Gone)?;
    link.reset(program).await?;
    let notices = match before {
        ScreenState::Off => vec![
            "the screen was off, so nobody knows how its program had set it. A full-screen \
             program that does not draw again must be started again"
                .to_owned(),
        ],
        _ => Vec::new(),
    };
    let result = Nothing {};
    Ok(Answer { result, notices })
}

async fn pane_set_size(core: Arc<Core>, args: PaneSetSize) -> Result<Answer<Nothing>, Refusal> {
    let cells = |wanted: u64, most: u16| {
        let wanted = u16::try_from(wanted).ok().filter(|n| *n <= most);
        wanted.and_then(NonZeroU16::new)
    };
    let (Some(cols), Some(rows)) = (cells(args.cols, MOST_COLS), cells(args.rows, MOST_ROWS))
    else {
        let why = format!("a terminal has 1 to {MOST_COLS} columns and 1 to {MOST_ROWS} rows");
        return refuse(Reason::InvalidParams, why);
    };
    if let Some((pane, editor)) = editor_of(&core, &args.pane).await? {
        editor.set_size(pane, (cols.get(), rows.get())).await?;
        return Ok(Nothing {}.into());
    }
    let (worker, program, _) = core.look(|model| program(model, &args.pane))?;
    let size = Size {
        cols,
        rows,
        ..first_size()
    };
    let link = core.link(&worker).ok_or(Trouble::Gone)?;
    core.streams.asked(&(worker, program), size);
    link.resize(program, size).await?;
    Ok(Nothing {}.into())
}

fields! {
    struct PaneSend {
        /// The pane. It can be hidden
        pane: PaneRef,
        /// The text. Control characters become spaces. For a program that does not know of pastes, the end of a line is Enter
        text: String,
        /// Press Enter after it, in the same piece
        enter: Option<bool>,
    }

    struct PanePress {
        /// The pane. It can be hidden
        pane: PaneRef,
        /// The keys. Before a key: `ctrl+`, `alt+`, `shift+`, or `super+`
        keys: Keys,
    }

    struct PaneWait {
        /// The pane. It can be hidden, and its program can have ended
        pane: PaneRef,
        /// How long to wait at most, such as 30s, 5m, 1h, or 0.5. Without it, there is no limit
        timeout: Option<Time>,
    }

    struct HowItEnded {
        /// How the program ended
        exit: Exit,
    }
}

/// The most text that can be sent at once, in bytes. Half of what can wait for a program.
const MOST_SENT: usize = 512 << 10;

async fn pane_send(core: Arc<Core>, args: PaneSend) -> Result<Answer<Nothing>, Refusal> {
    if args.text.len() > MOST_SENT {
        return refuse(Reason::NoRoom, "the text is longer than 512 KiB");
    }
    let enter = args.enter == Some(true);
    let text = args.text;
    if let Some((pane, editor)) = editor_of(&core, &args.pane).await? {
        editor
            .types(pane, editor::Typed::Text { text, enter })
            .await?;
        return Ok(Nothing {}.into());
    }
    type_into(&core, &args.pane, engine::Typed::Text { text, enter }).await
}

async fn pane_press(core: Arc<Core>, args: PanePress) -> Result<Answer<Nothing>, Refusal> {
    let Keys(names, keys) = args.keys;
    if let Some((pane, editor)) = editor_of(&core, &args.pane).await? {
        editor.types(pane, editor::Typed::Keys(names)).await?;
        return Ok(Nothing {}.into());
    }
    type_into(&core, &args.pane, engine::Typed::Keys(keys)).await
}

async fn type_into(
    core: &Core,
    pane: &PaneRef,
    typed: engine::Typed,
) -> Result<Answer<Nothing>, Refusal> {
    let ((worker, program), bytes) = encoded(core, pane, typed).await?;
    let link = core.link(&worker).ok_or(Trouble::Gone)?;
    link.send(program, bytes).await?;
    Ok(Nothing {}.into())
}

/// What goes to the program of a pane when somebody types this.
pub async fn encoded(
    core: &Core,
    pane: &PaneRef,
    typed: engine::Typed,
) -> Result<(engine::Terminal, Vec<u8>), Refusal> {
    let encoded = async {
        let terminal = until_connected(core, pane).await?;
        let encoded = core.engine.encode(terminal.clone(), typed).await;
        let bytes = encoded.or_else(|why| refuse(Reason::System, why))?;
        Ok::<_, Refusal>((terminal, bytes))
    };
    // With the time limit only here: what went to the worker cannot be taken back.
    let Ok(encoded) = timeout(PATIENCE, encoded).await else {
        let why = "the server does not have all output of this terminal yet";
        return refuse(Reason::NoAnswer, why);
    };
    encoded
}

async fn pane_wait(core: Arc<Core>, args: PaneWait) -> Result<Answer<HowItEnded>, Refusal> {
    let until = args.timeout.map(|Time(time)| Instant::now() + time);
    let ended = ended(&core, &args.pane);
    let exit = match until {
        None => ended.await?,
        Some(until) => match timeout_at(until, ended).await {
            Ok(exit) => exit?,
            Err(_) => return refuse(Reason::TimeLimit, "the program still runs"),
        },
    };
    Ok(HowItEnded { exit }.into())
}

async fn ended(core: &Core, pane: &PaneRef) -> Result<Exit, Refusal> {
    // Before the first look, so that no end is between the two.
    let mut ends = core.ends();
    let look = |model: &Model| {
        let (pane, worker) = model.look(model.resolve(pane)?)?;
        let Content::Terminal(terminal) = &pane.content else {
            return refuse(Reason::NoTerminal, "the pane has no terminal");
        };
        let program = worker.map(|worker| (worker.clone(), terminal.program));
        Ok((terminal.state, program))
    };
    let (_, waits_for) = core.look(look)?;
    let decided = |model: &Model| match look(model) {
        Ok((
            Life::Starting
            | Life::Running { .. }
            | Life::Ending
            | Life::Restarting { .. }
            | Life::StartingAgain,
            _,
        )) => None,
        Ok((Life::Ended(exit), _)) => Some(Ok(exit)),
        Ok((Life::Lost, _)) => {
            let why = "the worker of this program is gone, so nobody knows how it ended";
            Some(refuse(Reason::NoWorker, why))
        }
        Err(refusal) => Some(Err(refusal)),
    };
    loop {
        // First, because an end can take the pane with it.
        while let Ok((terminal, exit)) = ends.try_recv() {
            if Some(&terminal) == waits_for.as_ref() {
                return Ok(exit);
            }
        }
        if let Some(decided) = core.look(decided) {
            return decided;
        }
        tokio::select! {
            () = core.until(|model| decided(model).is_some()) => {}
            end = ends.recv() => if let Ok((terminal, exit)) = end
                && Some(&terminal) == waits_for.as_ref()
            {
                return Ok(exit);
            },
        }
    }
}

/// Whether a client can have this size.
pub fn is_possible(size: Size) -> bool {
    size.cols.get() <= MOST_COLS && size.rows.get() <= MOST_ROWS
}

/// The same for an editor and the area of its tab.
pub fn is_possible_room(room: EditorRoom) -> bool {
    [room.size, room.area]
        .iter()
        .all(|cells| cells.cols.get() <= MOST_COLS && cells.rows.get() <= MOST_ROWS)
}

fn is_starting(content: &Content) -> bool {
    match content {
        Content::Terminal(terminal) => terminal.state == Life::Starting,
        Content::Editor(editor) => match editor.state {
            Life::Starting | Life::Restarting { .. } | Life::StartingAgain => true,
            Life::Running { .. } | Life::Ended(_) | Life::Ending | Life::Lost => false,
        },
        Content::Empty | Content::View(_) | Content::Unknown(_) => false,
    }
}

/// Waits until the server knows what is in a pane that a client wants to show.
pub async fn until_known(core: &Core, pane: &PaneName) -> Result<(), Refusal> {
    let pane = named(pane)?;
    let known = async {
        until_connected(core, &pane).await?;
        // Every client hears of a new pane before its program has a screen.
        core.until(|model| {
            let pane = model.resolve(&pane).and_then(|pane| model.look(pane));
            !pane.is_ok_and(|(pane, _)| is_starting(&pane.content))
        })
        .await;
        Ok(())
    };
    match timeout(PATIENCE, known).await {
        Ok(known) => known,
        Err(_) => refuse(
            Reason::NoAnswer,
            "the worker of this pane does not answer yet",
        ),
    }
}

/// The terminal of a pane, for a client that wants to show it, and how its program ended. `from`:
/// the pane that the client runs in.
pub fn to_show(
    core: &Core,
    pane: &PaneName,
    from: Option<&str>,
) -> Result<(engine::Terminal, Option<Exit>), Refusal> {
    let pane = named(pane)?;
    core.look(|model| {
        let id = model.resolve(&pane)?;
        // One of another Kea is not this pane.
        let from = from.and_then(|from| named(&PaneName::Text(from.to_owned())).ok());
        if from.is_some_and(|from| model.resolve(&from).is_ok_and(|from| from == id)) {
            let why = "a pane cannot show itself: its output would come again and again, for ever";
            return refuse(Reason::OwnPane, why);
        }
        let ended = match &model.look(id)?.0.content {
            Content::Terminal(terminal) => match terminal.state {
                Life::Ended(exit) => Some(exit),
                _ => None,
            },
            Content::Empty | Content::Editor(_) | Content::View(_) | Content::Unknown(_) => None,
        };
        Ok((terminal(model, &pane)?, ended))
    })
}

/// The Neovim of a pane, for a client that wants to show it.
pub async fn editor_to_show(
    core: &Core,
    pane: &PaneName,
) -> Result<(PaneId, editor::Editor, Nvim), Refusal> {
    let (pane, editor) = the_editor_of(core, &named(pane)?).await?;
    let nvim = editor.to_show().await?;
    Ok((pane, editor, nvim))
}

pub fn named(pane: &PaneName) -> Result<PaneRef, Refusal> {
    let read = match pane {
        PaneName::Id(id) => Some(PaneRef::Id(*id)),
        PaneName::Text(own) => PaneRef::read(own.clone().into()),
    };
    match read {
        Some(pane) => Ok(pane),
        None => refuse(
            Reason::InvalidParams,
            format!("the pane {}", PaneRef::WRONG),
        ),
    }
}

/// The most text in one answer, as JSON. Below the limit of a message.
const MOST_TEXT: usize = MAX_JSON / 4 * 3;

async fn images_of(core: &Core, pane: &PaneRef) -> Result<Vec<PaneImage>, Refusal> {
    let terminal = until_connected(core, pane).await?;
    let images = core.engine.images(terminal).await;
    let images = images.or_else(|why| refuse(Reason::System, why))?;
    let named = images.into_iter().zip(1..);
    let named = named.map(|((name, width, height), number)| PaneImage {
        number,
        image: name.to_string(),
        width,
        height,
    });
    Ok(named.collect())
}

async fn image_list(core: Arc<Core>, args: ImageList) -> Result<Answer<Images>, Refusal> {
    let images = images_of(&core, &args.pane).await?;
    let larger = conversations::images::list(&core, &args.pane).await;
    Ok(Images { images, larger }.into())
}

async fn image_open(core: Arc<Core>, args: ImageOpen) -> Result<Answer<Nothing>, Refusal> {
    let step = match (args.to, args.number) {
        (Some(_), Some(_)) => {
            return refuse(Reason::InvalidParams, "give `number` or `to`, not both");
        }
        (Some(Beside::Next), None) => ImageStep::Next,
        (Some(Beside::Previous), None) => ImageStep::Previous,
        (Some(Beside::First), None) => ImageStep::First,
        (Some(Beside::Last), None) => ImageStep::Last,
        (None, number) => {
            let (pane, tab) = core.look(|model| {
                let pane = model.resolve(&args.pane)?;
                let (project, at) = model.tab_of(pane)?;
                Ok::<_, Refusal>((pane, project.tabs[at].id))
            })?;
            let images = images_of(&core, &args.pane).await?;
            let count = images.len();
            let wanted = number.unwrap_or(count as u64);
            let found = images.into_iter().find(|one| one.number == wanted);
            let Some(found) = found else {
                let why = match count {
                    0 => "the pane has no image".to_owned(),
                    _ => format!("the pane has no image {wanted}: it has {count}"),
                };
                return refuse(Reason::InvalidParams, why);
            };
            core.shows_tab(tab);
            ImageStep::Open {
                pane,
                image: found.image,
            }
        }
    };
    core.tell_window(client::Event::ShowsImage(step));
    Ok(Nothing {}.into())
}

async fn image_close(core: Arc<Core>, _: Nothing) -> Result<Answer<Nothing>, Refusal> {
    core.tell_window(client::Event::ShowsImage(ImageStep::Close));
    Ok(Nothing {}.into())
}

/// Reads the screen as it is when all output is in it that the server has now.
async fn pane_capture(core: Arc<Core>, args: PaneCapture) -> Result<Answer<Captured>, Refusal> {
    let id = core.look(|model| model.resolve(&args.pane))?;
    if core.look(|model| model.view_in(id).is_ok()) {
        if args.lines.is_some() || args.unwrap.is_some() || args.layers.is_some() {
            let why =
                "a view has no `lines`, no `unwrap`, and no `layers`: all of it is in the answer";
            return refuse(Reason::InvalidParams, why);
        }
        if args.picture.is_some() {
            let looks = plugin::view::Looks {
                theme: args.theme,
                width: args.width,
                height: args.height,
                state: args.state,
            };
            let mut result = view_captured(Vec::new());
            result.png = Some(plugin::view::still(&core, id, looks).await?);
            return Ok(result.into());
        }
        if args.theme.is_some()
            || args.width.is_some()
            || args.height.is_some()
            || args.state.is_some()
        {
            let why = "`theme`, `width`, `height`, and `state` are of a picture: give `picture`";
            return refuse(Reason::InvalidParams, why);
        }
        let (rows, notices) = plugin::view::capture(&core, id).await?;
        return Ok(Answer {
            result: view_captured(rows),
            notices,
        });
    }
    let of_a_picture = [
        args.picture.is_some(),
        args.theme.is_some(),
        args.width.is_some(),
        args.height.is_some(),
        args.state.is_some(),
    ];
    if of_a_picture.contains(&true) {
        let why =
            "only a view has a picture. The text of a terminal or an editor: kea capture <pane>";
        return refuse(Reason::InvalidParams, why);
    }
    if let Some((pane, editor)) = editor_of(&core, &args.pane).await? {
        if args.lines.is_some() || args.unwrap.is_some() {
            let why = "an editor has no `lines` and no `unwrap`: scroll in it, or read the file";
            return refuse(Reason::InvalidParams, why);
        }
        let picture = editor.capture(pane, args.layers == Some(true)).await?;
        return captured(picture);
    }
    if args.layers.is_some() {
        let why = "only an editor has `layers`";
        return refuse(Reason::InvalidParams, why);
    }
    let how = engine::How {
        before: args.lines.map_or(0, |lines| lines as usize),
        wrapped: match args.unwrap {
            Some(true) => Wrapped::Joined,
            Some(false) | None => Wrapped::Rows,
        },
    };
    let Ok(read) = timeout(PATIENCE, read(&core, &args.pane, how)).await else {
        let why = "the server does not have all output of this terminal yet";
        return refuse(Reason::NoAnswer, why);
    };
    let engine::Capture { shown, lost } = read?;
    let room = |rows: &[String]| rows.iter().map(|row| room_of(row)).sum::<usize>();
    let Some(left) = MOST_TEXT.checked_sub(room(&shown.screen)) else {
        return refuse(Reason::NoRoom, "the text of the screen is too long");
    };
    let hidden = shown.before.is_none();
    let mut lines = shown.before.unwrap_or_default();
    let left_out = keep_newest(&mut lines, left);
    let mut notices = Vec::new();
    if lost {
        notices.push("some output never came to the server, so the text can be wrong".to_owned());
    }
    if left_out > 0 {
        notices.push(format!(
            "the oldest {left_out} rows had no place in the answer"
        ));
    }
    if hidden {
        let why = "the program is in the middle of a very long sequence, so the rows behind it \
                   cannot be read now";
        notices.push(why.to_owned());
    }
    let cursor = |at: Option<u16>| at.map(|at| u64::from(at) + 1);
    let result = Captured {
        lines: Rows(lines),
        screen: Rows(shown.screen),
        cols: shown.cols.into(),
        rows: shown.rows.into(),
        cursor_row: cursor(shown.cursor.map(|(row, _)| row)),
        cursor_col: cursor(shown.cursor.map(|(_, col)| col)),
        title: Some(shown.title).filter(|title| !title.is_empty()),
        alternate: shown.alternate,
        lost,
        left_out: left_out as u64,
        lines_hidden: hidden.then_some(true),
        mode: None,
        unsaved: None,
        command_line: None,
        question: None,
        waits: None,
        layers: None,
        png: None,
    };
    Ok(Answer { result, notices })
}

fn view_captured(rows: Vec<String>) -> Captured {
    let widest = rows.iter().map(|row| row.chars().count()).max();
    Captured {
        lines: Rows(Vec::new()),
        cols: widest.unwrap_or(0) as u64,
        rows: rows.len() as u64,
        screen: Rows(rows),
        cursor_row: None,
        cursor_col: None,
        title: None,
        alternate: false,
        lost: false,
        left_out: 0,
        lines_hidden: None,
        mode: None,
        unsaved: None,
        command_line: None,
        question: None,
        waits: None,
        layers: None,
        png: None,
    }
}

fn captured(picture: editor::Picture) -> Result<Answer<Captured>, Refusal> {
    let clean = |rows: Vec<String>| rows.iter().map(|row| kea_term::harmless(row)).collect();
    let picture = editor::Picture {
        rows: clean(picture.rows),
        waits: picture.waits.map(clean),
        command_line: picture.command_line.map(|line| kea_term::harmless(&line)),
        question: picture.question.map(harmless),
        ..picture
    };
    let waiting = picture.waits.iter().flatten();
    // What it says while it waits is there twice, also as a notice.
    let room =
        |rows: &mut dyn Iterator<Item = &String>| rows.map(|row| room_of(row)).sum::<usize>();
    let layers = (picture.layers.as_ref()).map_or(0, |layers| layers.to_string().len());
    if room(&mut picture.rows.iter()) + 2 * room(&mut waiting.into_iter()) + layers > MOST_TEXT {
        return refuse(Reason::NoRoom, "the text of the screen is too long");
    }
    let waits = match picture.rows.is_empty() {
        true => "Kea has no picture yet: Neovim waits for a key",
        false => "Neovim waits for a key, so the screen can be an old one",
    };
    let notices = picture.waits.iter().map(|said| match said.is_empty() {
        true => waits.to_owned(),
        false => {
            let said = said.join(" ");
            let words: Vec<_> = said.split_whitespace().collect();
            format!("{waits}. It says: {}", words.join(" "))
        }
    });
    let mut notices: Vec<_> = notices.collect();
    if let Some(asked) = &picture.question {
        let text = asked.text.lines().collect::<Vec<_>>().join(" ");
        let choices = match asked.choices.is_empty() {
            true => "One writes the answer".to_owned(),
            false => format!("The choices: {}", asked.choices.join(" | ")),
        };
        notices.push(format!(
            "The editor asks the person: {text} {choices}. Leave the answer to them, unless they want it from you: \
             'kea editor answer <pane> {} <answer>'",
            asked.number
        ));
    } else if let (None, Some(line)) = (&picture.waits, &picture.command_line) {
        notices.push(format!(
            "The command line is open, and not in this text: {line}"
        ));
    }
    let result = Captured {
        lines: Rows(Vec::new()),
        cols: picture.cols as u64,
        rows: picture.rows.len() as u64,
        screen: Rows(picture.rows),
        cursor_row: picture.cursor.map(|(row, _)| row + 1),
        cursor_col: picture.cursor.map(|(_, col)| col + 1),
        title: None,
        alternate: false,
        lost: false,
        left_out: 0,
        lines_hidden: None,
        mode: Some(picture.mode),
        unsaved: picture.unsaved.then_some(true),
        command_line: picture.command_line,
        question: picture.question,
        waits: picture.waits.map(Rows),
        layers: picture.layers.map(EditorPicture),
        png: None,
    };
    Ok(Answer { result, notices })
}

/// The text of a question can come from a file, so nothing in it reaches a terminal as a command.
fn harmless(asked: Asked) -> Asked {
    let rows = asked.text.lines().map(kea_term::harmless);
    let choices = asked.choices.iter();
    Asked {
        number: asked.number,
        text: rows.collect::<Vec<_>>().join("\n"),
        choices: choices.map(|choice| kea_term::harmless(choice)).collect(),
    }
}

fields! {
    struct EditorAnswer {
        /// The pane of the editor
        pane: PaneRef,
        /// The number of the question, from `editor show`. Another one that opened meanwhile gets no answer
        question: u64,
        /// One of the choices: its words or its number, from 1. Or the text, when the question wants one
        answer: String,
    }

    struct EditorMessages {
        /// The editor pane. Without it: the one of `editor show`
        pane: Option<PaneRef>,
        /// Your own pane: without `pane`, the editor is one of the same project
        from: Option<PaneRef>,
    }

    struct EditorSetup {
        /// The pane beside which it opens
        pane: PaneRef,
    }

    struct EditorRestart {
        /// The pane of the editor. Its Neovim can have others too. Without one: every editor of this server
        pane: Option<PaneRef>,
        /// Every editor, after a question in this pane about text that is not saved. It does not wait for the answer
        ask: Option<bool>,
    }

    struct Messages {
        /// What it said, one message after the other
        text: Lines,
    }
}

async fn editor_answer(core: Arc<Core>, args: EditorAnswer) -> Result<Answer<Nothing>, Refusal> {
    let (pane, editor) = the_editor_of(&core, &args.pane).await?;
    let answer = editor::Typed::Answer {
        number: args.question,
        answer: editor::Said::Words(args.answer),
    };
    editor.types(pane, answer).await?;
    Ok(Nothing {}.into())
}

async fn editor_page(core: Arc<Core>, args: EditorPage) -> Result<Answer<IsPage>, Refusal> {
    let (pane, editor) = the_editor_of(&core, &args.pane).await?;
    let page = editor
        .turn_page(pane, args.to.map(|to| to == Reads::Page))
        .await?;
    Ok(IsPage { page }.into())
}

async fn editor_colours(core: Arc<Core>, args: EditorColours) -> Result<Answer<Nothing>, Refusal> {
    let (pane, editor) = the_editor_of(&core, &args.pane).await?;
    let gets = args.get == Some(true);
    let is_agent = || {
        if Caller::there().is_some() {
            return true;
        }
        let mut chain = Caller::chain().into_iter();
        core.look(|model| chain.any(|process| model.pane_of_process(process).is_some()))
    };
    if gets && is_agent() {
        let why = "only the person takes them from the network. Without `--get`, it offers them";
        return refuse(Reason::InvalidParams, why);
    }
    editor.ask_colours(pane, args.buffer, gets).await?;
    Ok(Nothing {}.into())
}

async fn editor_bring(core: Arc<Core>, args: EditorBring) -> Result<Answer<Nothing>, Refusal> {
    let (pane, editor) = the_editor_of(&core, &args.pane).await?;
    editor.types(pane, editor::Typed::Show(args.buffer)).await?;
    Ok(Nothing {}.into())
}

async fn editor_hints(core: Arc<Core>, args: EditorHints) -> Result<Answer<HasHints>, Refusal> {
    let (_, editor) = the_editor_of(&core, &args.pane).await?;
    let to = args.to.map(|to| to == Switch::On);
    let hints = editor.turn_hints(to).await?;
    Ok(HasHints { hints }.into())
}

async fn editor_messages(
    core: Arc<Core>,
    args: EditorMessages,
) -> Result<Answer<Messages>, Refusal> {
    let Some(pane) = editor_meant(&core, args.pane, args.from)? else {
        return refuse(Reason::NoEditor, NONE_SEEN);
    };
    let (_, editor) = the_editor_of(&core, &pane).await?;
    let text = Lines(editor.messages().await?);
    Ok(Messages { text }.into())
}

async fn editor_setup(core: Arc<Core>, args: EditorSetup) -> Result<Answer<NewPane>, Refusal> {
    let (login, _) = core.login.get().await;
    let env = environment::for_editor(&login, &core.starter);
    let Some(file) = setup::file(&env).await else {
        return refuse(Reason::System, "the folder of the setup does not answer");
    };
    let opens = PaneEdit {
        pane: args.pane,
        file: file.into_os_string().into(),
        line: None,
        column: None,
        direction: None,
        reuse: Some(true),
        row: None,
        name: None,
    };
    pane_edit(core, opens).await
}

async fn editor_restart(core: Arc<Core>, args: EditorRestart) -> Result<Answer<Nothing>, Refusal> {
    if args.ask == Some(true) {
        let Some(pane) = args.pane else {
            return refuse(Reason::InvalidParams, "`ask` needs the pane to ask in");
        };
        let (pane, editor) = the_editor_of(&core, &pane).await?;
        editor.types(pane, editor::Typed::Restart).await?;
        return Ok(Nothing {}.into());
    }
    let programs = match args.pane {
        None => restart::running(&core),
        Some(pane) => core.look(|model| {
            let pane = model.resolve(&pane)?;
            match &model.look(pane)?.0.content {
                Content::Editor(editor) => Ok(vec![editor.program]),
                _ => refuse(Reason::NoEditor, "the pane has no editor"),
            }
        })?,
    };
    match restart(&core, programs, &[]).await {
        Ok(errors) if errors.is_empty() => Ok(Nothing {}.into()),
        Ok(errors) => {
            let errors = errors.into_iter().collect::<Vec<_>>().join("\n");
            let why =
                format!("the editor restarted, and its files are open, but it says: {errors}");
            refuse(Reason::Setup, why)
        }
        Err(No::Refused(refusal)) => Err(refusal),
        Err(No::Unsaved(texts)) => {
            let files = texts.into_iter().map(|(_, _, file)| match &file[..] {
                "" => "text without a file name".to_owned(),
                _ => file,
            });
            let why = format!(
                "nothing restarted, because this text is not saved: {}. It is the person's: ask them to save it",
                files.collect::<Vec<_>>().join(", ")
            );
            refuse(Reason::Unsaved, why)
        }
    }
}

/// Which editor pane an agent means, also when it names none. `from`: its own pane.
pub fn editor_meant(
    core: &Core,
    pane: Option<PaneRef>,
    from: Option<PaneRef>,
) -> Result<Option<PaneRef>, Refusal> {
    if pane.is_some() {
        return Ok(pane);
    }
    let seen = core.look(|model| match from {
        Some(from) => Ok::<_, Refusal>(model.seen_from(model.resolve(&from)?)),
        None => Ok(model.seen()),
    })?;
    Ok(seen.map(|seen| PaneRef::Id(seen.pane)))
}

async fn pick_files(core: Arc<Core>, args: PickIn) -> Result<Answer<PickedRows>, Refusal> {
    pick(&core, pick::Source::Files, args).await
}

async fn pick_text(core: Arc<Core>, args: PickIn) -> Result<Answer<PickedRows>, Refusal> {
    if args.query.trim().is_empty() {
        return refuse(Reason::InvalidParams, "`query` is empty");
    }
    pick(&core, pick::Source::Text, args).await
}

async fn pick_diagnostics(core: Arc<Core>, args: KnownIn) -> Result<Answer<PickedRows>, Refusal> {
    known(&core, args, |_, _| Ok(What::Diagnostics)).await
}

async fn pick_symbols(core: Arc<Core>, args: NamedIn) -> Result<Answer<PickedRows>, Refusal> {
    if args.query.trim().is_empty() {
        return refuse(Reason::InvalidParams, "`query` is empty");
    }
    let args = KnownIn {
        query: Some(args.query),
        project: args.project,
        pane: args.pane,
        limit: args.limit,
    };
    known(&core, args, |_, _| Ok(What::Symbols)).await
}

async fn pick_outline(core: Arc<Core>, args: KnownIn) -> Result<Answer<PickedRows>, Refusal> {
    known(&core, args, What::outline).await
}

async fn pick_changed(core: Arc<Core>, args: KnownIn) -> Result<Answer<PickedRows>, Refusal> {
    // An agent in a worktree means its own changes.
    let pane = core.look(|model| match &args.pane {
        Some(pane) if args.project.is_none() => model.resolve(pane).map(Some),
        _ => Ok(None),
    })?;
    known(&core, args, move |_, _| Ok(What::Changed(pane))).await
}

async fn pick_list(core: Arc<Core>, args: KnownIn) -> Result<Answer<PickedRows>, Refusal> {
    let named = core.look(|model| {
        let pane = args.pane.as_ref().and_then(|pane| model.resolve(pane).ok());
        pane.filter(|pane| model.runs_editor(*pane))
    });
    let list = |model: &Model, project| {
        let seen = || model.seen_in(project).map(|seen| seen.pane);
        Ok(What::List(named.map_or_else(seen, Ok)?))
    };
    known(&core, args, list).await
}

/// The rows that Neovim or Git has.
async fn known(
    core: &Arc<Core>,
    args: KnownIn,
    what: impl FnOnce(&Model, usize) -> Result<What, Refusal>,
) -> Result<Answer<PickedRows>, Refusal> {
    let (project, what) = core.look(|model| {
        let project = match (&args.project, &args.pane) {
            (Some(project), None) => model.position(project)?,
            (None, Some(pane)) => model.project_with(model.resolve(pane)?)?,
            _ => return refuse(Reason::InvalidParams, "give one of `project` and `pane`"),
        };
        Ok((model.projects[project].id, what(model, project)?))
    })?;
    let given = Given::new(core.clone(), what, project)?;
    let args = PickIn {
        query: args.query.unwrap_or_default(),
        project: Some(ProjectRef::Id(project)),
        folder: None,
        pane: None,
        all: None,
        limit: args.limit,
    };
    pick(core, pick::Source::Given(Arc::new(given)), args).await
}

async fn pick_folders(core: Arc<Core>, args: FoldersIn) -> Result<Answer<FoundFolders>, Refusal> {
    let folder = args.folder.map_or("~".into(), OsString::from);
    let all = args.all.unwrap_or(false);
    let found = pick::folders::of(folder.into(), &core.home, all).await?;
    let mut notices = Vec::new();
    if found.is_cut {
        notices.push("it stopped at a limit, so there can be more".to_owned());
    }
    let result = FoundFolders {
        folder: found.folder.into_os_string().into(),
        rows: found.rows,
        cut: found.is_cut,
    };
    Ok(Answer { result, notices })
}

/// The file and the line of a preview.
fn place_of(args: PreviewIn) -> Result<(PathBuf, u64), Refusal> {
    let file = PathBuf::from(OsString::from(args.file));
    if !file.is_absolute() {
        return refuse(Reason::InvalidParams, "`file` must be a whole path");
    }
    Ok((file, args.line.unwrap_or(1)))
}

async fn pick_colours(core: Arc<Core>, args: PreviewIn) -> Result<Answer<Coloured>, Refusal> {
    let (file, line) = place_of(args)?;
    let name = Text::from(file.clone().into_os_string());
    let colours = async {
        let (worker, program) = core.look(|model| model.neovim_around(&file))?;
        let editor = core.editor(&worker, program)?;
        let read = tokio::task::spawn_blocking(move || pick::preview::code(&file, line));
        let code = timeout(READS, read).await.ok()?.ok()?.ok()??;
        editor.colours(name, code).await
    };
    let colours = colours.await.unwrap_or_default();
    Ok(Coloured { colours }.into())
}

async fn pick_preview(_: Arc<Core>, args: PreviewIn) -> Result<Answer<Previewed>, Refusal> {
    let (file, line) = place_of(args)?;
    let read = tokio::task::spawn_blocking(move || pick::preview::of(&file, line));
    let Ok(read) = timeout(READS, read).await else {
        return refuse(Reason::NoAnswer, "the disk does not answer");
    };
    let (is, first, rows) = match read.unwrap_or_else(|broke| Err(broke.into())) {
        Ok(Preview::Lines { first, rows }) => (PreviewOf::Lines, first, rows),
        Ok(Preview::Binary) => (PreviewOf::Binary, 1, Vec::new()),
        Err(why) => return refuse(Reason::System, format!("cannot read it: {why}")),
    };
    let rows = Rows(rows);
    Ok(Previewed { is, first, rows }.into())
}

/// The same search as in the window, until it is done.
async fn pick(
    core: &Core,
    source: pick::Source,
    args: PickIn,
) -> Result<Answer<PickedRows>, Refusal> {
    if args.query.len() > PICK_TEXT || args.query.contains(['\n', '\r']) {
        let why = format!("`query` must be one line of at most {PICK_TEXT} bytes");
        return refuse(Reason::InvalidParams, why);
    }
    let limit = args.limit.unwrap_or(50);
    if !(1..=MOST_PICKED).contains(&limit) {
        let why = format!("`limit` is not from 1 to {MOST_PICKED}");
        return refuse(Reason::InvalidParams, why);
    }
    let (folders, open_files, heard_of) = core.look(|model| {
        let folders = match (&args.project, args.folder, &args.pane) {
            (Some(project), None, None) => model.folders(project)?,
            (None, Some(folder), None) => vec![folder],
            (None, None, Some(pane)) => model.folders_of(model.resolve(pane)?)?,
            _ => {
                let why = "give one of `project`, `folder`, and `pane`";
                return refuse(Reason::InvalidParams, why);
            }
        };
        Ok((folders, model.open_files(), HeardFolders::for_caller(model)))
    })?;
    if folders
        .iter()
        .any(|folder| !Path::new(&OsString::from(folder.clone())).is_absolute())
    {
        return refuse(Reason::InvalidParams, "`folder` must be a whole path");
    }
    let count = folders.len();
    let wanted = pick::Wanted {
        source,
        folders,
        hidden: heard_of.hidden(),
        open_files,
        all: args.all.unwrap_or(false),
        rows: MOST_PICKED,
        bytes: PICKED_BYTES,
    };
    let wake = Arc::new(Notify::new());
    let pick = Pick::open(wanted, &core.picks, wake.clone())?;
    pick.ask(Query {
        number: 0,
        text: args.query,
        first: 0,
        rows: limit,
    });
    let done = async {
        loop {
            match pick.take() {
                Some(picked) if picked.state != PickState::Runs => return picked,
                _ => wake.notified().await,
            }
        }
    };
    let Ok(picked) = timeout(PICKS, done).await else {
        return refuse(Reason::NoAnswer, "the disk does not answer");
    };
    let names = |folders: &[Text]| {
        let names = folders.iter().map(|folder| OsString::from(folder.clone()));
        let names: Vec<_> = names.map(|name| name.display().to_string()).collect();
        names.join(", ")
    };
    let missing = names(&picked.missing);
    if count > 0 && picked.missing.len() == count {
        let why = format!("not there, or nobody may read it: {missing}");
        return refuse(Reason::Folder, why);
    }
    let cut = match picked.state {
        PickState::Failed => return refuse(Reason::System, "the search broke"),
        PickState::Cut => true,
        PickState::Runs | PickState::Done => false,
    };
    let mut notices = Vec::new();
    if !picked.missing.is_empty() {
        notices.push(format!(
            "not searched, because it is not there or nobody may read it: {missing}"
        ));
    }
    notices.extend(picked.says.clone());
    let shown = picked.rows.len() as u64;
    if cut {
        notices.push("the search stopped at a limit, so there can be more".to_owned());
    } else if shown < picked.total {
        notices.push(format!("{shown} of {}. '--limit' gives more", picked.total));
    }
    let result = PickedRows {
        rows: picked.rows,
        total: picked.total,
        cut,
        says: picked.says,
    };
    Ok(Answer { result, notices })
}

const NONE_SEEN: &str = "no editor with a file is open. 'kea edit <file>' opens one";

async fn editor_show(core: Arc<Core>, args: EditorShow) -> Result<Answer<ShownEditor>, Refusal> {
    let Some(pane) = editor_meant(&core, args.pane, args.from)? else {
        return Ok(Answer {
            result: ShownEditor { editor: None },
            notices: vec![NONE_SEEN.to_owned()],
        });
    };
    let (pane, editor) = the_editor_of(&core, &pane).await?;
    let view = editor.see(pane).await?;
    let is_cut = view.selection.as_ref().is_some_and(|selected| selected.cut);
    let notices = is_cut.then(|| "cut here: the selection goes on".to_owned());
    Ok(Answer {
        result: ShownEditor { editor: Some(view) },
        notices: notices.into_iter().collect(),
    })
}

/// The same for every agent: a paste. It is the whole path, because nobody knows in which folder the agent is.
async fn editor_mention(
    core: Arc<Core>,
    args: EditorMention,
) -> Result<Answer<Mentioned>, Refusal> {
    let agent = match args.pane {
        Some(pane) => core.look(|model| model.resolve(&pane))?,
        None => core.look(Model::agent_meant).ok_or_else(|| {
            let why = "nobody knows which agent you mean. Type to it first, or name its pane: 'kea agents' has them";
            Refusal::new(Reason::NoSuchPane, why)
        })?,
    };
    let Some(editor) = editor_meant(&core, None, Some(PaneRef::Id(agent)))? else {
        return refuse(Reason::NoEditor, NONE_SEEN);
    };
    let (pane, editor) = the_editor_of(&core, &editor).await?;
    let view = editor.see(pane).await?;
    let Holds::File { file } = view.holds else {
        return refuse(Reason::NoEditor, "the editor shows no file now");
    };
    let text = mention(&file, view.selection.map(|selected| selected.range))?;
    let typed = engine::Typed::Text {
        text: text.clone(),
        enter: false,
    };
    type_into(&core, &PaneRef::Id(agent), typed).await?;
    let result = Mentioned { pane: agent, text };
    Ok(result.into())
}

/// As Claude Code and others read it, with a space so that the person can type on.
fn mention(file: &Text, selected: Option<Selection>) -> Result<String, Refusal> {
    let path = match file {
        Text::Utf8(path) if !path.contains(|c: char| c.is_control() || c == '"') => path,
        Text::Utf8(_) | Text::Bytes(_) => {
            let why =
                "no prompt can have the name of this file: it has a quote or a control character";
            return refuse(Reason::InvalidParams, why);
        }
    };
    let lines = selected.map_or(String::new(), |Selection { start, end, .. }| {
        // Two corners of a block can be the other way round.
        match (start.line.min(end.line), start.line.max(end.line)) {
            (first, last) if first == last => format!("#L{first}"),
            (first, last) => format!("#L{first}-{last}"),
        }
    });
    Ok(match path.contains(char::is_whitespace) {
        true => format!("@\"{path}{lines}\" "),
        false => format!("@{path}{lines} "),
    })
}

async fn editor_read(core: Arc<Core>, args: EditorRead) -> Result<Answer<ReadText>, Refusal> {
    let first = args.first.unwrap_or(1);
    if first == 0 || args.last.is_some_and(|last| last < first) {
        let why = "the lines count from 1, and `last` is not before `first`";
        return refuse(Reason::InvalidParams, why);
    }
    let mut notices = Vec::new();
    let read = match (args.pane, args.file) {
        (Some(_), Some(_)) => {
            return refuse(Reason::InvalidParams, "give a pane or a file, and not both");
        }
        (None, Some(file)) => {
            let (read, busy) = read_file(&core, file, first, args.last).await?;
            if busy {
                notices.push(
                    "another editor did not answer. It can have this file too, with newer text that is not saved"
                        .to_owned(),
                );
            }
            read
        }
        (pane, None) => {
            let Some(pane) = editor_meant(&core, pane, args.from)? else {
                return refuse(Reason::NoEditor, NONE_SEEN);
            };
            let (pane, editor) = the_editor_of(&core, &pane).await?;
            let read = editor.read(Which::Pane(pane), first, args.last).await?;
            read.ok_or_else(|| Refusal::new(Reason::NoEditor, "the pane has no text"))?
        }
    };
    if first > read.lines {
        let why = format!("the text has only {} lines", read.lines);
        return refuse(Reason::InvalidParams, why);
    }
    if read.cut {
        notices.push(format!(
            "cut here: the text goes on after line {}, and has {} lines. '--first' and '--last' choose others",
            read.last, read.lines
        ));
    }
    let file = match read.holds {
        Holds::File { file } => Some(file),
        Holds::Unnamed | Holds::Help { .. } | Holds::Terminal { .. } | Holds::Other { .. } => None,
    };
    let result = ReadText {
        text: Lines(read.text),
        file,
        unsaved: read.unsaved,
        first,
        last: read.last,
        lines: read.lines,
        cut: read.cut,
    };
    Ok(Answer { result, notices })
}

/// Any Neovim can have loaded a file, also without a pane. Two can have it: then the one with text that is
/// not saved has more to say. Also gives whether one did not answer.
pub async fn read_file(
    core: &Core,
    file: Text,
    first: u64,
    last: Option<u64>,
) -> Result<(Passage, bool), Refusal> {
    let names = names_of(file.clone()).await;
    let mut asked = JoinSet::new();
    for editor in core.editors() {
        let names = names.clone();
        asked.spawn(async move { editor.read(Which::File(&names), first, last).await });
    }
    let (mut found, mut trouble) = (None::<Passage>, None);
    while let Some(answer) = asked.join_next().await {
        match answer.unwrap_or(Ok(None)) {
            Ok(Some(read)) if found.as_ref().is_none_or(|_| read.unsaved) => found = Some(read),
            Ok(_) => {}
            Err(refusal) => trouble = Some(refusal),
        }
    }
    match (found, trouble) {
        (Some(read), trouble) => Ok((read, trouble.is_some())),
        // That one can have it.
        (None, Some(refusal)) => Err(refusal),
        (None, None) => Err(not_open(&file).await),
    }
}

/// A file by the name that somebody gave, and by its real one.
pub async fn names_of(file: Text) -> Vec<Text> {
    let mut names = vec![file.clone()];
    let real = real_path(&PathBuf::from(OsString::from(file))).await;
    names.extend(real.map(|real| Text::from(real.into_os_string())));
    names
}

/// Why a file that no editor has cannot be asked for.
pub async fn not_open(file: &Text) -> Refusal {
    let path = PathBuf::from(OsString::from(file.clone()));
    let asked = tokio::task::spawn_blocking(move || std::fs::metadata(path));
    let why = match timeout(REAL_PATH, asked).await {
        Ok(Ok(Ok(found))) if found.is_dir() => "this is a folder, and no file",
        Ok(Ok(Err(error))) if error.kind() == io::ErrorKind::NotFound => {
            "there is no such file, and no editor has one with this name"
        }
        _ => {
            "no editor has this file open, so all of it is on the disk: read it there, or open it with 'kea edit'"
        }
    };
    Refusal::new(Reason::NoEditor, why)
}

pub async fn the_editor_of(
    core: &Core,
    pane: &PaneRef,
) -> Result<(PaneId, editor::Editor), Refusal> {
    let editor = editor_of(core, pane).await?;
    editor.ok_or_else(|| Refusal::new(Reason::NoEditor, "the pane has no editor"))
}

/// The editor in a pane, when it has one that can be asked.
async fn editor_of(
    core: &Core,
    pane: &PaneRef,
) -> Result<Option<(PaneId, editor::Editor)>, Refusal> {
    let id = core.look(|model| model.resolve(pane))?;
    let started = core.until(|model| {
        !model
            .look(id)
            .is_ok_and(|(pane, _)| is_starting(&pane.content))
    });
    if timeout(START, started).await.is_err() {
        return Err(Trouble::NoAnswer.into());
    }
    let found = core.look(|model| {
        let (pane, worker) = model.look(id)?;
        match &pane.content {
            Content::Editor(editor) => Ok::<_, Refusal>(Some((editor.clone(), worker.cloned()))),
            Content::Empty | Content::Terminal(_) | Content::View(_) | Content::Unknown(_) => {
                Ok(None)
            }
        }
    })?;
    let Some((shown, worker)) = found else {
        return Ok(None);
    };
    let editor = worker.and_then(|worker| core.editor(&worker, shown.program));
    match (editor, shown.state) {
        (Some(editor), _) => Ok(Some((id, editor))),
        (None, Life::Lost) if let Some(socket) = core.starter.left_neovim(shown.program) => {
            let why = format!(
                "the worker of this pane was ended, so Kea does not reach its Neovim any more. The \
                 Neovim still runs, with all text that is not saved. {}",
                editor::how_to_save(&socket)
            );
            refuse(Reason::Ended, why)
        }
        (None, Life::Ended(_) | Life::Lost) => refuse(
            Reason::Ended,
            "the Neovim of this pane has ended. Text that was not saved is in its swap file: open \
             the file again to get it back",
        ),
        (
            None,
            Life::Starting
            | Life::Running { .. }
            | Life::Ending
            | Life::Restarting { .. }
            | Life::StartingAgain,
        ) => refuse(Reason::Ended, "the Neovim of this pane is ending"),
    }
}

/// The rows from before a picture of a stream.
pub async fn earlier(
    core: &Core,
    stream: Option<Arc<Stream>>,
    picture: u64,
    part: u64,
    rows: u64,
) -> Result<Earlier, Refusal> {
    let gone = || {
        let why = "this stream has no such picture of a terminal now, or no such part, or a full-screen program covers its rows";
        Refusal::new(Reason::NoScreen, why)
    };
    let stream = stream.ok_or_else(gone)?;
    let Source::Terminal(terminal) = &stream.source else {
        return Err(gone());
    };
    let wanted = engine::Wanted {
        picture,
        part: usize::try_from(part).unwrap_or(usize::MAX),
        rows: rows.min(EARLIER_ROWS) as usize,
        stream: stream.clone(),
    };
    let read = core.engine.earlier(terminal.clone(), wanted).await;
    let read = read.or_else(|why| refuse(Reason::System, why))?;
    let kea_term::Earlier {
        cols,
        rows,
        output,
        more,
        goes_on,
        ..
    } = read.ok_or_else(gone)?;
    Ok(Earlier {
        cols: NonZeroU16::new(cols).ok_or_else(gone)?,
        rows: rows as u64,
        output: String::from_utf8_lossy(&output).into_owned(),
        more: more as u64,
        goes_on,
    })
}

/// The next bytes of an image that a picture of a stream names.
pub async fn image(
    core: &Core,
    stream: Option<Arc<Stream>>,
    name: &str,
    from: u64,
) -> Result<ImagePiece, Refusal> {
    let gone = || Refusal::new(Reason::NoScreen, "this terminal has no such image now");
    let stream = stream.ok_or_else(gone)?;
    let Source::Terminal(terminal) = &stream.source else {
        return Err(gone());
    };
    let wanted = name.parse().map_err(|()| gone())?;
    let png = core.engine.image(terminal.clone(), wanted).await;
    let file = match png.or_else(|why| refuse(Reason::System, why))? {
        Some(png) => png,
        None => {
            let pane = named(&stream.pane)?;
            let larger = conversations::images::one(core, &pane, name).await;
            Arc::new(larger.ok_or_else(gone)?)
        }
    };
    let rest = usize::try_from(from).ok().and_then(|from| file.get(from..));
    let rest = rest.ok_or_else(gone)?;
    let piece = &rest[..rest.len().min(IMAGE_PIECE)];
    Ok(ImagePiece {
        bytes: BASE64_STANDARD.encode(piece),
        more: (rest.len() - piece.len()) as u64,
    })
}

/// Waits for the worker, and until the screen has caught up.
async fn read(core: &Core, pane: &PaneRef, how: engine::How) -> Result<engine::Capture, Refusal> {
    let terminal = until_connected(core, pane).await?;
    let read = core.engine.read(terminal, how).await;
    read.or_else(|why| refuse(Reason::System, why))
}

/// Waits until the worker of a pane told what it has, and gives the terminal of the pane.
async fn until_connected(core: &Core, pane: &PaneRef) -> Result<engine::Terminal, Refusal> {
    let (worker, _) = core.look(|model| terminal(model, pane))?;
    let connects = |worker: &Worker| worker.state == WorkerState::Connecting;
    let found = |model: &Model| {
        let mut workers = model.workers.iter();
        !workers.any(|known| known.id == worker && connects(known))
    };
    core.until(found).await;
    // The worker can have news.
    core.look(|model| terminal(model, pane))
}

/// The program of a pane, when its screen can be there.
pub fn terminal(model: &Model, pane: &PaneRef) -> Result<engine::Terminal, Refusal> {
    let (worker, program, screen) = program(model, pane)?;
    if screen == ScreenState::Off {
        let PaneId(pane) = model.resolve(pane)?;
        let why = format!(
            "the screen of this pane is off, because the server ended while it worked on it, and \
             that could go on for ever. The program goes on. For an empty screen from now on: kea \
             pane reset {pane}"
        );
        return refuse(Reason::NoScreen, why);
    }
    Ok((worker, program))
}

/// The worker and the program of a pane, when both can be there, and what its screen is.
fn program(model: &Model, pane: &PaneRef) -> Result<(WorkerId, ProgramId, ScreenState), Refusal> {
    let (pane, worker) = model.look(model.resolve(pane)?)?;
    let Content::Terminal(terminal) = &pane.content else {
        return refuse(Reason::NoTerminal, "the pane has no terminal");
    };
    match (terminal.state, worker) {
        (Life::Lost, _) | (_, None) => {
            let why = "the worker of this program is gone, and the screen with it";
            refuse(Reason::NoWorker, why)
        }
        (_, Some(worker)) => {
            model.usable(worker)?;
            Ok((worker.clone(), terminal.program, terminal.screen))
        }
    }
}

/// Leaves out the oldest rows until the others fit in so many bytes. Gives how many it left out.
fn keep_newest(lines: &mut Vec<String>, mut left: usize) -> usize {
    let fit = lines.iter().rev().take_while(|row| {
        let rest = left.checked_sub(room_of(row));
        left = rest.unwrap_or(left);
        rest.is_some()
    });
    let left_out = lines.len() - fit.count();
    lines.drain(..left_out);
    left_out
}

/// The bytes of a text in a list, as JSON.
fn room_of(text: &str) -> usize {
    let escaped = text.bytes().filter(|b| matches!(b, b'"' | b'\\')).count();
    // Two quotes and a comma. `kea-term` takes out the control characters.
    text.len() + escaped + 3
}

/// How long a read waits for a terminal, after a restart most of all. As long as every command waits
/// for a worker.
const PATIENCE: Duration = Duration::from_secs(5);

/// How large a terminal is until a client shows it. The worker keeps each size with the output that
/// was for it, so a later one takes nothing away.
pub fn first_size() -> Size {
    let (cols, rows) = (NonZeroU16::MIN, NonZeroU16::MIN);
    Size {
        cols: cols.saturating_add(79),
        rows: rows.saturating_add(23),
        cell_width: 0,
        cell_height: 0,
    }
}

async fn project_new(core: Arc<Core>, args: ProjectNew) -> Result<Answer<NewProject>, Refusal> {
    let ProjectNew {
        name,
        goal,
        folder,
        local,
        agent,
        model,
        remote_control,
    } = args;
    let remote_control = (remote_control == Some(true)).then_some(RemoteControl::On);
    let lead = lead(agent, model)?;
    let (folders, goal) = (folder.0, goal.unwrap_or_default());
    if goal.len() > notes::LONGEST_GOAL {
        let why = format!("a goal has {} bytes at most", notes::LONGEST_GOAL);
        return refuse(Reason::InvalidParams, why);
    }
    // All that the state refuses, before the disk has a folder for it.
    core.look(|model| {
        let mut model = model.clone();
        model.new_project(name.clone(), folders.clone());
        model.check()
    })?;
    for folder in &folders {
        folder_is_there(folder).await?;
    }
    let own = match local {
        Some(true) => Place::Local,
        Some(false) | None => Place::Cloud {
            id: core.cloud.new_id()?,
        },
    };
    let made = make_notes(&core, name.clone(), goal).await?;
    let notes_folder = Text::from(made.clone().into_os_string());
    let begins_in = folders.first().unwrap_or(&notes_folder).clone();
    let made_in_state = core.act(|draft| {
        let project = draft.model.new_project(name, folders);
        let new = draft.model.project(&ProjectRef::Id(project))?;
        (new.notes_folder, new.place) = (Some(notes_folder.clone()), own);
        new.remote_control = remote_control;
        let tab = lead
            .as_ref()
            .map(|_| orchestrator_tab(&mut draft.model, project, begins_in))
            .transpose()?;
        Ok((project, tab))
    });
    let (project, tab) = made_in_state.inspect_err(|_| notes::unmake(&made))?;
    let mut new = NewProject {
        project,
        notes_folder,
        tab: None,
        pane: None,
        agent_failed: None,
        why: None,
    };
    let (Some(lead), Some((tab, pane))) = (lead, tab) else {
        return Ok(new.into());
    };
    (new.tab, new.pane) = (Some(tab), Some(pane));
    let agent = lead.0;
    let mut started = start_orchestrator(core, pane, lead).await;
    if remote_control.is_some() && agent == Harness::Pi {
        let word = agent.word();
        let why = format!("'{word}' has no remote control, and ignores it. Claude Code has it");
        started.notices.push(why);
    }
    (new.agent_failed, new.why) = (started.failed, started.why);
    Ok(Answer {
        result: new,
        notices: started.notices,
    })
}

/// The agent that a new project starts, and its program. A new project always has an orchestrator: without a word of
/// an agent, it is Claude. `None`: only for a test.
fn lead(
    agent: Option<Harness>,
    model: Option<String>,
) -> Result<Option<(Harness, Vec<Text>)>, Refusal> {
    if agent.is_none() && model.is_none() && starts_no_agent() {
        return Ok(None);
    }
    let agent = agent.unwrap_or(Harness::Claude);
    Ok(Some((agent, agent_program(agent, model)?)))
}

/// The tab of the orchestrator of a new project, with an empty pane yet. In the same step as the project, so that no
/// command sees one without the other.
pub fn orchestrator_tab(
    model: &mut Model,
    project: ProjectId,
    folder: Text,
) -> Result<(TabId, PaneId), Refusal> {
    let project = ProjectRef::Id(project);
    let name = Some(LEAD.to_owned());
    let (tab, pane) = model.new_tab(&project, name, folder, None)?;
    // Before the agent runs, so that it hears it at its start.
    model.orchestrates(pane, true)?;
    Ok((tab, pane))
}

/// What became of the start of an orchestrator.
struct Started {
    failed: Option<AgentFailed>,
    why: Option<String>,
    notices: Vec<String>,
}

/// Starts the orchestrator in its pane. When it does not start, the pane stays, empty, and so does the project.
async fn start_orchestrator(
    core: Arc<Core>,
    pane: PaneId,
    (agent, program): (Harness, Vec<Text>),
) -> Started {
    let opening = Opening {
        app: None,
        view: None,
        program: Some(program),
        env: None,
        task: None,
        // As one from the list of an empty pane.
        after: After::Shell,
        begins: None,
        again: None,
    };
    match start_in(core, pane, opening).await {
        Ok(answer) => Started {
            failed: None,
            why: None,
            notices: answer.notices,
        },
        Err(refusal) => {
            let (failed, why) = match refusal.cause {
                Some(Cause::NotFound) => {
                    let why = format!("'{}' was not found", agent.word());
                    (AgentFailed::Missing, why)
                }
                None => (AgentFailed::Other, refusal.why),
            };
            Started {
                failed: Some(failed),
                why: Some(why),
                notices: Vec::new(),
            }
        }
    }
}

/// For tests of other things: with this file in the home folder, a new project starts no agent when the command names
/// none, so that no test starts a real one. A file, because a server that a command starts gets only the variables of
/// [`environment::NEEDED`]. A release build does not know it.
const NO_AGENT: &str = ".kea-test-no-agent";

fn starts_no_agent() -> bool {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    cfg!(debug_assertions) && home.is_some_and(|home| home.join(NO_AGENT).exists())
}

/// The program and its arguments. No shell reads the model, and it cannot be another option of the agent.
fn agent_program(agent: Harness, model: Option<String>) -> Result<Vec<Text>, Refusal> {
    let mut program = vec![agent.word().to_owned()];
    if let Some(model) = model {
        if model.is_empty() || model.starts_with('-') || model.contains(char::is_control) {
            let why = "`model` is empty, begins with '-', or has a control character";
            return refuse(Reason::InvalidParams, why);
        }
        program.extend(["--model".to_owned(), model]);
    }
    Ok(program.into_iter().map(Text::Utf8).collect())
}

async fn project_notes(
    core: Arc<Core>,
    args: ProjectNotes,
) -> Result<Answer<NotesFolder>, Refusal> {
    let notes_folder = notes_of(&core, &args.project).await?;
    Ok(NotesFolder { notes_folder }.into())
}

/// The small folder of a project, which is made when it has none.
pub async fn notes_of(core: &Arc<Core>, project: &ProjectRef) -> Result<Text, Refusal> {
    let (id, name, has) = core.look(|model| {
        let project = &model.projects[model.position(project)?];
        if let Owner::Guest { .. } = project.owner {
            let why = "this is a place for a project of another machine, and the README is there";
            return refuse(Reason::InvalidParams, why);
        }
        if project.stage.goes() {
            model.is_active(project.id)?;
        }
        let has = project.notes_folder.clone();
        Ok::<_, Refusal>((project.id, project.name.clone(), has))
    })?;
    if let Some(notes_folder) = has {
        folder_is_there(&notes_folder).await.map_err(|mut gone| {
            let path = path_of(&notes_folder);
            gone.why += &format!(". To make it again, empty: mkdir -p '{}'", path.display());
            gone
        })?;
        return Ok(notes_folder);
    }
    let made = make_notes(core, name, String::new()).await?;
    let own = Text::from(made.clone().into_os_string());
    // Another caller can have been quicker.
    let notes_folder = core.act(|draft| {
        let project = draft.model.project(&ProjectRef::Id(id))?;
        Ok(project.notes_folder.get_or_insert(own.clone()).clone())
    });
    if notes_folder.as_ref().ok() != Some(&own) {
        notes::unmake(&made);
    }
    notes_folder
}

async fn make_notes(core: &Core, name: String, goal: String) -> Result<PathBuf, Refusal> {
    let place = (core.others.place)();
    let place = place.map_err(|why| Refusal::new(Reason::System, why))?;
    let shown = place.display().to_string();
    let made = tokio::task::spawn_blocking(move || notes::make(&place, &name, &goal));
    let failed = |e: String| {
        let why = format!(
            "the small folder of the project cannot be made in {shown}: {e}. \
             Change the place with 'kea settings set project_folder <folder>'"
        );
        Refusal::new(Reason::System, why)
    };
    let made = made.await.map_err(|e| failed(e.to_string()))?;
    made.map_err(|e| failed(e.to_string()))
}

async fn folder_is_there(folder: &Text) -> Result<(), Refusal> {
    let path = path_of(folder);
    let asked = tokio::task::spawn_blocking({
        let path = path.clone();
        move || std::fs::metadata(path).map(|found| found.is_dir())
    });
    let why = match timeout(REAL_PATH, asked).await {
        Ok(Ok(Ok(true))) => return Ok(()),
        Ok(Ok(Ok(false))) => "is not a folder",
        Ok(Ok(Err(e))) if e.kind() == io::ErrorKind::NotFound => "is not there",
        _ => "cannot be read now",
    };
    let mut refusal = Refusal::new(
        Reason::InvalidParams,
        format!("the folder {} {why}", path.display()),
    );
    refusal.cause = Some(Cause::NotFound);
    Err(refusal)
}

async fn project_open(
    core: Arc<Core>,
    args: ProjectOpen,
) -> Result<Answer<OpenedProject>, Refusal> {
    // Without a `/` at its end.
    let own: PathBuf = path_of(&args.folder).components().collect();
    let folder = Text::from(own.clone().into_os_string());
    let has = |project: &Project, names: &[PathBuf]| {
        let mut folders = project.folders.iter();
        folders.any(|folder| names.contains(&path_of(folder)))
    };
    let named = [own.clone()];
    let is_named = core.look(|model| model.projects.iter().any(|project| has(project, &named)));
    // The disk is asked only when no project has the folder by this name.
    let linked = match is_named {
        true => Vec::new(),
        false => same_folders(&core, &own).await,
    };
    let lead = lead(None, None)?;
    let (mut opened, lead) = core.act(|draft| {
        let model = &mut draft.model;
        let find = |names: &[PathBuf]| model.projects.iter().find(|project| has(project, names));
        let found = find(&named).or_else(|| find(&linked));
        found.map_or(Ok(()), |project| model.is_active(project.id))?;
        let found = found.map(|project| (project.id, project.tabs.first().map(|tab| tab.id)));
        // Only a new project starts its orchestrator.
        let (project, tab, lead) = match found {
            Some((project, tab)) => (project, tab, None),
            None => {
                let name = model.name_for(&own);
                let project = model.new_project(name, vec![folder.clone()]);
                (project, None, lead)
            }
        };
        let (tab, pane) = match (tab, &lead) {
            (Some(tab), _) => (tab, None),
            (None, Some(_)) => {
                let (tab, pane) = orchestrator_tab(model, project, folder)?;
                (tab, Some(pane))
            }
            (None, None) => {
                let project = ProjectRef::Id(project);
                (model.new_tab(&project, None, folder, None)?.0, None)
            }
        };
        let opened = OpenedProject {
            project,
            tab,
            pane,
            agent_failed: None,
            why: None,
        };
        Ok((opened, lead))
    })?;
    let mut notices = Vec::new();
    if let (Some(lead), Some(pane)) = (lead, opened.pane) {
        let started = start_orchestrator(core, pane, lead).await;
        (opened.agent_failed, opened.why) = (started.failed, started.why);
        notices = started.notices;
    }
    Ok(Answer {
        result: opened,
        notices,
    })
}

/// The folders of all projects that are this one by another name. All are asked at once, so many on a disk that is
/// gone take no longer than one.
async fn same_folders(core: &Core, own: &Path) -> Vec<PathBuf> {
    let Some(own) = real_path(own).await else {
        return Vec::new();
    };
    let folders: HashSet<_> = core.look(|model| {
        let folders = model.projects.iter().flat_map(|project| &project.folders);
        folders.map(path_of).collect()
    });
    let mut asked = JoinSet::new();
    for folder in folders {
        asked.spawn(async move { (real_path(&folder).await, folder) });
    }
    let asked = asked.join_all().await.into_iter();
    asked
        .filter_map(|(real, folder)| (real.as_ref() == Some(&own)).then_some(folder))
        .collect()
}

fn path_of(folder: &Text) -> PathBuf {
    PathBuf::from(OsString::from(folder.clone()))
}

fn project_list(draft: &mut Draft, args: ProjectList) -> Result<Projects, Refusal> {
    let is_archived = args.archived == Some(true);
    let all = draft.model.projects.iter();
    // One that is removed is here for as long as something of it is left.
    let all = all.filter(|project| (project.stage == Stage::Archived) == is_archived);
    let mut projects: Vec<_> = all.filter(|project| Hears::caller_of(project)).collect();
    projects.sort_by_key(|project| {
        let key = project.key(&draft.machine);
        draft.model.place(&key)
    });
    let projects = projects.into_iter().map(|p| shown((**p).clone()));
    Ok(Projects {
        projects: projects.collect(),
    })
}

async fn project_show(core: Arc<Core>, args: ProjectShow) -> Result<Answer<ShownProject>, Refusal> {
    let project = core.look(|model| {
        let project = &model.projects[model.position(&args.project)?];
        match Hears::caller_of(project) {
            true => Ok((**project).clone()),
            false => refuse(Reason::NoSuchProject, "there is no such project"),
        }
    })?;
    let project = shown(project);
    let goal = match project.notes_folder.as_ref().map(path_of) {
        Some(folder) => {
            let asked = tokio::task::spawn_blocking(move || notes::goal(&folder));
            timeout(REAL_PATH, asked)
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
        }
        None => None,
    };
    Ok(ShownProject { project, goal }.into())
}

/// What a limited machine sees: not the comments, which quote lines of files, and below `read` only names and
/// status.
fn shown(mut project: Project) -> Project {
    let Some(level) = Caller::level().filter(|_| Caller::is_limited()) else {
        return project;
    };
    project.comments.clear();
    if level < Level::Read {
        project.folders.clear();
        project.notes_folder = None;
        let tabs = project.tabs.iter_mut();
        let panes = tabs.flat_map(|tab| panes_in(&mut tab.layout));
        let hidden = project.hidden.iter_mut().map(|hidden| &mut hidden.pane);
        panes.into_iter().chain(hidden).for_each(without_paths);
    }
    project
}

fn panes_in(layout: &mut Layout) -> Vec<&mut Pane> {
    match layout {
        Layout::Pane(pane) => vec![pane],
        Layout::Split { parts, .. } => (parts.iter_mut())
            .flat_map(|part| panes_in(&mut part.layout))
            .collect(),
    }
}

fn without_paths(pane: &mut Pane) {
    let none = || Text::Utf8(String::new());
    pane.folder = none();
    if let Content::Editor(editor) = &mut pane.content {
        (editor.file, editor.root) = (none(), None);
        // It has the name of the file.
        editor.review = None;
    }
}

fn project_rename(draft: &mut Draft, args: ProjectRename) -> Result<Nothing, Refusal> {
    let id = draft.model.project(&args.project)?.id;
    draft.model.free(&args.name);
    draft.model.project(&ProjectRef::Id(id))?.name = args.name;
    Ok(Nothing {})
}

fn project_move(draft: &mut Draft, args: ProjectMove) -> Result<Nothing, Refusal> {
    let into = |flag: Option<bool>, section| {
        let is_set = flag == Some(true);
        is_set.then_some(NewPlace::Into(section))
    };
    let before = args.before.as_ref();
    let after = args.after.as_ref();
    let mut all = [
        before.map(|other| NewPlace::Beside(Side::Before, other)),
        after.map(|other| NewPlace::Beside(Side::After, other)),
        into(args.top, Section::List),
        into(args.fixed_top, Section::Top),
        into(args.bottom, Section::Bottom),
    ]
    .into_iter()
    .flatten();
    let (Some(to), None) = (all.next(), all.next()) else {
        let why = "say one place: before or after another project, the top of the list, fixed to the top, or the bottom";
        return refuse(Reason::InvalidParams, why);
    };
    let what = (&args.project, to);
    (draft.model).move_project(what, args.among.0, &draft.machine)?;
    Ok(Nothing {})
}

fn project_fold(draft: &mut Draft, args: ProjectFold) -> Result<Nothing, Refusal> {
    let is_folded = args.off != Some(true);
    let among = args.among.0;
    (draft.model).fold(&args.project, is_folded, &among, &draft.machine)?;
    Ok(Nothing {})
}

async fn project_remove(
    core: Arc<Core>,
    args: ProjectRemove,
) -> Result<Answer<RemovedProject>, Refusal> {
    let mut result = RemovedProject {
        panes: None,
        busy: None,
        why: None,
        files: None,
        buffers: None,
        goes: None,
        others: None,
        stays: None,
        waits: None,
    };
    let (project, panes, is_open) = core.look(|model| {
        let project = &model.projects[model.position(&args.project)?];
        let panes = archive::panes_of(model, project.id)?;
        Ok::<_, Refusal>((project.clone(), panes, what_is_open(model, project)))
    })?;
    let (id, stage) = (project.id, project.stage);
    // An older window, or a script from before, must not delete by accident.
    if args.delete_all_data != Some(true) && args.open != Some(StillOpen::Ask) {
        let goes = removal::goes(&core, id).await;
        return refuse(Reason::InvalidParams, goes.asks(&project.name));
    }
    let named = args.buffers.unwrap_or_default();
    if args.open == Some(StillOpen::Ask) || stage != Stage::Removed {
        let known = (&named[..], args.panes, args.seen);
        if let (None, Some(why)) = (args.open, is_open) {
            let why = format!("{why}. To see all of it: --open ask. To end it: --open end");
            return refuse(Reason::NotEmpty, why);
        }
        if let Some(way) = archive::stops(&core, &panes, args.open, known).await? {
            (result.files, result.buffers) = way.texts();
            (result.panes, result.busy, result.why) = (Some(panes), Some(way.busy), Some(way.why));
            let all = removal::goes(&core, id).await;
            (result.goes, result.others, result.stays) =
                (Some(all.goes), all.others, Some(all.stays));
            return Ok(result.into());
        }
        cloud::can_remove(&core, &project)?;
        tasks::can_cancel_all(&core, id).await?;
    }
    // Before the last pane ends, so that what is left is for the person who waits here.
    let clears = core.removals.0.lock().await;
    let ends = core.archives.0.lock().await;
    let guests = guests::Claim::new(&core, id);
    core.act(|draft| draft.model.removes(&ProjectRef::Id(id)))?;
    if !core.settled().await {
        archive::back(&core, id, stage);
        return refuse(Reason::System, "the state cannot be written to the disk");
    }
    if stage != Stage::Removed
        && let Err(stays) = archive::end_all(&core, id, named).await
    {
        return match stays {
            archive::Stays::All(refusal) => {
                archive::back(&core, id, stage);
                Err(refusal)
            }
            archive::Stays::Some(mut refusal) => {
                refusal.why +=
                    ". Kea tries it again, and the project goes when all its panes ended";
                Err(refusal)
            }
        };
    }
    drop(ends);
    let rest = removal::clear(&core, id).await;
    if !rest.left.is_empty() {
        let why = format!(
            "not all of the project is gone. Still there:\n{}\nThe same command tries it again, and so does Kea",
            rest.left.join("\n")
        );
        return refuse(Reason::System, why);
    }
    let stays = rest
        .stays
        .into_iter()
        .map(|one| format!("this stays: {one}"));
    let waits = rest.waits.map(|why| {
        format!("the project is gone here. {why}. Kea goes on by itself: see 'kea cloud show'")
    });
    drop(clears);
    let waits: Vec<_> = waits.into_iter().chain(guests.end().await).collect();
    result.waits = (!waits.is_empty()).then(|| waits.join(". "));
    Ok(Answer {
        result,
        notices: stays.chain(waits).collect(),
    })
}

/// Why a project cannot go before somebody says that all in it may end.
fn what_is_open(model: &Model, project: &Project) -> Option<String> {
    if !project.tabs.is_empty() || !project.hidden.is_empty() {
        return Some("the project still has panes, in tabs or hidden".to_owned());
    }
    if model.is_in_use(project) {
        let why =
            "the project has no panes, but its worker still has programs, see 'kea worker list'";
        return Some(why.to_owned());
    }
    let mut tasks = model.tasks.iter();
    let task = tasks.find(|task| task.project == project.id && !tasks::is_done(task))?;
    Some(format!(
        "the project has tasks that are not done, such as {}, see 'kea task list --project {}'",
        task.id, project.id.0
    ))
}

fn folder_add(draft: &mut Draft, args: FolderAdd) -> Result<Nothing, Refusal> {
    let project = draft.model.project(&args.project)?;
    project.folders.push(args.folder);
    Ok(Nothing {})
}

fn folder_remove(draft: &mut Draft, args: FolderRemove) -> Result<Nothing, Refusal> {
    let project = draft.model.project(&args.project)?;
    // As paths, so that a `/` at the end makes no difference.
    let path = |folder: &Text| PathBuf::from(OsString::from(folder.clone()));
    let wanted = path(&args.folder);
    let Some(at) = project.folders.iter().position(|f| path(f) == wanted) else {
        return refuse(
            Reason::InvalidParams,
            "the project does not have this folder",
        );
    };
    project.folders.remove(at);
    Ok(Nothing {})
}

/// So often a program is given to a worker. A worker can go away just then, because its last
/// program was forgotten.
const TRIES: usize = 3;

/// What a new pane has.
#[derive(Clone, Copy)]
pub enum App {
    Terminal,
    Empty,
}

/// What runs in a new pane.
struct Opening {
    app: Option<App>,
    /// The plugin whose view it shows.
    view: Option<String>,
    program: Option<Vec<Text>>,
    env: Option<Environment>,
    /// The task that its pane does.
    task: Option<u64>,
    after: After,
    /// `None`: an empty screen.
    begins: Option<Begins>,
    /// It takes the place of a program that is lost.
    again: Option<Again>,
}

/// Starts a program in the pane that `place` gives. The pane is on disk before the program starts, so a
/// crash loses none. When it does not start, `undo` takes back what `place` did.
async fn open<R>(
    core: Arc<Core>,
    opening: Opening,
    undo: impl Fn(&mut Model, PaneId) -> Result<(), Refusal>,
    place: impl FnOnce(&mut Draft, Option<Runs>) -> Result<(PaneId, R), Refusal>,
) -> Result<Answer<R>, Refusal> {
    let Opening {
        app,
        view,
        program,
        env,
        task,
        after,
        begins,
        again,
    } = opening;
    if program.is_none() && after == After::Shell {
        let why = "`shell_after` is for a `program`: without one, the pane has the shell at once";
        return refuse(Reason::InvalidParams, why);
    }
    if let Some(plugin) = view {
        if app.is_some() || program.is_some() || env.is_some() || task.is_some() {
            let why = "a pane with a `view` has no `app`, no `program`, no `env`, and no `task`";
            return refuse(Reason::InvalidParams, why);
        }
        plugin::view::is_there(&core, &plugin).await?;
        let new = core.act(|draft| {
            let (pane, new) = place(draft, Some(Runs::View(plugin.clone())))?;
            // Only now its project is known.
            plugin::is_on(&core, &plugin, draft.model.view_in(pane)?.1)?;
            Ok(new)
        });
        return new.map(Into::into);
    }
    if let App::Empty = app.unwrap_or(App::Terminal) {
        if program.is_some() || env.is_some() || task.is_some() {
            let why = "an empty pane has no `program`, no `env`, and no `task`";
            return refuse(Reason::InvalidParams, why);
        }
        return core
            .act(|draft| place(draft, None))
            .map(|(_, new)| new.into());
    }
    let env = env.unwrap_or_default();
    if let Some(name) = environment::not_to_give(&env) {
        let why = format!(
            "`{name}` belongs to the terminal of the pane or to Kea, and `env` cannot set it"
        );
        return refuse(Reason::InvalidParams, why);
    }
    let (login, mut notices) = core.login.get().await;
    let env = environment::with(&login, env);
    let mut words = program.unwrap_or_default().into_iter();
    let command = words.next().unwrap_or_else(|| environment::shell(&env));
    let args: Vec<_> = words.collect();
    let runs = Runs::Program {
        interactive: shell::is_interactive(&command, &args),
        command: command.clone(),
        after,
    };
    let folder = again.as_ref().and_then(|again| again.folder.clone());
    let kept = match &again {
        Some(again) => Kept::again(again),
        None => Kept::new([slice::from_ref(&command), &args].concat(), None, after),
    };
    let begins = begins.unwrap_or_else(|| Begins {
        size: first_size(),
        rows: Vec::new(),
    });
    let mut id = new_worker_id()?;
    let (pane, mut worker, new) = core.act(|draft| {
        let (pane, new) = place(draft, Some(runs))?;
        let worker = draft.model.worker_for(pane, id)?;
        if let Some(program) = draft.model.program_in(pane) {
            core.resumes.put(program, kept);
        }
        Ok((pane, worker, new))
    })?;
    if let Some(task) = task {
        // The number of the pane is on the disk first, or another one could get it after a crash, and the task too.
        core.settled().await;
        if let Err(refusal) = tasks::give(&core, task, pane).await {
            core.act(|draft| undo(&mut draft.model, pane))?;
            return Err(refusal);
        }
    }
    let mut tries = 1;
    let mut refusal: Refusal = loop {
        core.settled().await;
        let what = (&command, &args[..], folder.as_ref());
        match give(&core, pane, &worker, what, &env, &begins).await {
            Ok(()) => {
                notices.extend(lingering_notice(&core).await);
                return Ok(Answer {
                    result: new,
                    notices,
                });
            }
            // It can still start. Then the pane says so.
            Err(Trouble::NoAnswer) => return Err(Trouble::NoAnswer.into()),
            Err(Trouble::Gone) if tries < TRIES => {
                tries += 1;
                id = new_worker_id()?;
                worker = core.act(|draft| draft.model.worker_for(pane, id))?;
            }
            Err(trouble) => break trouble.into(),
        }
    };
    // Somebody else can have ended it.
    let _ = core.act(|draft| undo(&mut draft.model, pane));
    if let Some(task) = task {
        refusal.why +=
            &format!(". Nobody does task {task} now: kea task claim {task}, or give it again");
    }
    Err(refusal)
}

/// Tells once in the life of the server, at its first program, that a logout ends them.
async fn lingering_notice(core: &Core) -> Vec<String> {
    if core.told_lingering.swap(true, Ordering::Relaxed) {
        return Vec::new();
    }
    let lingering = match launch::way().await {
        Ok(way) => launch::lingering(way).await,
        Err(_) => Lingering::Unknown,
    };
    match lingering {
        Lingering::Off => vec![
            "your programs end when you log out. To keep them: loginctl enable-linger".to_owned(),
        ],
        Lingering::On | Lingering::NotNeeded | Lingering::Unknown => Vec::new(),
    }
}

fn new_worker_id() -> Result<WorkerId, Refusal> {
    let random = file::random().map(|digits| digits[..8].to_owned());
    let id = random.map_err(|e| e.to_string());
    match id.and_then(|id| WorkerId::try_from(id).map_err(str::to_owned)) {
        Ok(id) => Ok(id),
        Err(why) => refuse(Reason::System, why),
    }
}

/// Asks the worker to start the program of a pane.
async fn give(
    core: &Core,
    pane: PaneId,
    worker: &WorkerId,
    (command, args, folder): (&Text, &[Text], Option<&Text>),
    env: &Environment,
    begins: &Begins,
) -> Result<(), Trouble> {
    let found = core.look(|model| match model.look(pane) {
        Ok((pane, _)) => match &pane.content {
            Content::Terminal(terminal) => {
                let project = model.projects[model.project_with(pane.id).ok()?].id;
                Some((terminal.program, pane.folder.clone(), project))
            }
            Content::Empty | Content::Editor(_) | Content::View(_) | Content::Unknown(_) => None,
        },
        Err(_) => None,
    });
    let Some((program, own, project)) = found else {
        let why = "the pane was ended before its program started".to_owned();
        return Err(Trouble::NoWorker(why));
    };
    let mut env = environment::for_pane(env, &core.starter, pane, worker, core.claude().port());
    if let Some(token) = core.resumes.token(program) {
        let name = Text::Utf8(resume::TOKEN.to_owned());
        env.0.push((name, Text::Utf8(token)));
    }
    let mods = core.plugins.claude_mods(project).await;
    environment::add_folders(&mut env, kea_claude::PLUGINS, mods);
    let start = Start {
        program,
        command: command.clone(),
        args: args.to_vec(),
        folder: folder.cloned().unwrap_or(own),
        env,
    };
    let link = core.link(worker).ok_or(Trouble::Gone)?;
    link.start(start, Some(begins.clone())).await
}

async fn tab_new(core: Arc<Core>, args: TabNew) -> Result<Answer<NewTab>, Refusal> {
    let opening = Opening {
        app: args.app,
        view: args.view,
        program: args.program,
        env: args.env,
        task: args.task,
        after: After::Nothing,
        begins: None,
        again: None,
    };
    let (guest, here) = (Caller::guest(), core.machine.clone());
    open(core, opening, Model::remove, |draft, runs| {
        let project = match (args.project, guest, args.from) {
            (Some(project), _, _) => project,
            (None, Some(guest), _) => ProjectRef::Id(draft.model.guest_place(guest, &here)),
            (None, None, Some(from)) => {
                let pane = draft.model.resolve(&from)?;
                let at = draft.model.project_with(pane)?;
                ProjectRef::Id(draft.model.projects[at].id)
            }
            (None, None, None) => return refuse(Reason::InvalidParams, "<project> is missing"),
        };
        let folder = match args.folder {
            Some(folder) => folder,
            None => {
                let project = draft.model.project(&project)?;
                (project.folders.first().cloned()).unwrap_or_else(|| draft.home.clone())
            }
        };
        let (tab, pane) = (draft.model).new_tab(&project, args.name, folder, runs)?;
        name(&mut draft.model, pane, args.pane_name)?;
        Ok((pane, NewTab { tab, pane }))
    })
    .await
}

/// Opens a tab with what goes on from before. `check` can still refuse it, in the step that makes the pane.
pub async fn tab_with(
    core: Arc<Core>,
    project: ProjectId,
    folder: Option<Text>,
    again: Again,
    check: impl FnOnce(&Model) -> Result<(), Refusal>,
) -> Result<Answer<(TabId, PaneId)>, Refusal> {
    let opening = Opening {
        app: None,
        view: None,
        program: Some(again.command.clone()),
        env: None,
        task: None,
        after: again.after,
        begins: None,
        again: Some(again),
    };
    let project = ProjectRef::Id(project);
    open(core, opening, Model::remove, |draft, runs| {
        check(&draft.model)?;
        let own = draft.model.project(&project)?.folders.first().cloned();
        let folder = folder.or(own).unwrap_or_else(|| draft.home.clone());
        let (tab, pane) = (draft.model).new_tab(&project, None, folder, runs)?;
        Ok((pane, (tab, pane)))
    })
    .await
}

fn tab_rename(draft: &mut Draft, args: TabRename) -> Result<Nothing, Refusal> {
    draft.model.tab(args.tab)?.name = Some(args.name);
    Ok(Nothing {})
}

async fn tab_close(core: Arc<Core>, args: TabClose) -> Result<Answer<ClosedTab>, Refusal> {
    let panes = core.look(|model| model.panes_of(args.tab))?;
    let busy = args.busy.unwrap_or(Busy::Hide);
    if busy != Busy::Hide {
        let way = in_the_way(&core, &panes).await?;
        if way.stops(busy, &[], None) {
            return Ok(ClosedTab {
                ended: Vec::new(),
                hidden: Vec::new(),
                busy: Some(way.busy),
                why: Some(way.why),
            }
            .into());
        }
    }
    let closed = close(&core, panes, Unsaved::Keep, busy).await?;
    let (ended, hidden): (Vec<_>, Vec<_>) =
        (closed.into_iter()).partition(|(_, closed)| *closed == Closed::Ended);
    let ids = |panes: Vec<(PaneId, Closed)>| panes.into_iter().map(|(id, _)| id).collect();
    Ok(ClosedTab {
        ended: ids(ended),
        hidden: ids(hidden),
        busy: None,
        why: None,
    }
    .into())
}

async fn pane_split(core: Arc<Core>, args: PaneSplit) -> Result<Answer<NewPane>, Refusal> {
    let opening = Opening {
        app: args.app,
        view: args.view,
        program: args.program,
        env: args.env,
        task: args.task,
        after: After::Nothing,
        begins: None,
        again: None,
    };
    open(core, opening, Model::remove, |draft, runs| {
        let old = draft.model.resolve(&args.pane)?;
        let direction = args.direction.unwrap_or(Direction::Right);
        let pane = (draft.model).split(old, direction, args.folder, runs)?;
        name(&mut draft.model, pane, args.name)?;
        Ok((pane, NewPane { pane }))
    })
    .await
}

/// Not with a word that a command knows itself: in a pane, `kea pane close save` is about that pane.
fn name(model: &mut Model, pane: PaneId, name: Option<Label>) -> Result<(), Refusal> {
    if let Some(name) = &name {
        let word = folded(name.as_str());
        if let Some(command) = all()
            .list()
            .iter()
            .find(|command| command.knows(&word, is_key))
        {
            let command = command.name.replace('.', " ");
            let why = format!("'{word}' is a word of '{command}', so no pane can have this name");
            return refuse(Reason::InvalidParams, why);
        }
    }
    model.name(pane, name)
}

fn pane_rename(draft: &mut Draft, args: PaneRename) -> Result<Nothing, Refusal> {
    let pane = draft.model.resolve(&args.pane)?;
    name(&mut draft.model, pane, args.name.0)?;
    Ok(Nothing {})
}

const LONGEST_MODEL: usize = 40;

/// A program chose this text, and the window shows it: short, and nothing in it that hides or turns.
fn agent_model(draft: &mut Draft, args: AgentModel) -> Result<Nothing, Refusal> {
    let pane = draft.model.resolve(&args.pane)?;
    let model = args.model.trim();
    let odd = |c: char| c.is_control() || pick::turns_or_hides(c);
    if model.chars().count() > LONGEST_MODEL || model.chars().any(odd) {
        return refuse(
            Reason::InvalidParams,
            "a model has at most 40 characters that are safe to show",
        );
    }
    linked(draft, pane)?.model = (!model.is_empty()).then(|| model.to_owned());
    Ok(Nothing {})
}

fn linked(draft: &mut Draft, pane: PaneId) -> Result<&mut Linked, Refusal> {
    if !draft.model.runs(pane) {
        return refuse(Reason::NoTerminal, "nothing runs in this pane");
    }
    Ok(draft.model.linked.entry(pane).or_default())
}

/// Far above each window of today, and far below what a client in JavaScript counts wrong.
const MOST_TOKENS: u64 = 1_000_000_000;

fn agent_context(draft: &mut Draft, args: AgentContext) -> Result<Nothing, Refusal> {
    let pane = draft.model.resolve(&args.pane)?;
    let is_real = |number| (1..=MOST_TOKENS).contains(&number);
    let context = match (args.tokens, args.window) {
        (None, None) => None,
        (Some(tokens), Some(window)) if is_real(tokens) && is_real(window) => Some(Context {
            tokens,
            window,
            // More than fits is possible after a change to a smaller model.
            percent: ((tokens * 100 + window / 2) / window).min(100) as u8,
        }),
        _ => {
            let why = "say both `tokens` and `window`, each from 1 to 1000000000, or none of them";
            return refuse(Reason::InvalidParams, why);
        }
    };
    linked(draft, pane)?.context = context;
    Ok(Nothing {})
}

async fn pane_start(core: Arc<Core>, args: PaneStart) -> Result<Answer<Nothing>, Refusal> {
    let pane = core.look(|model| {
        let pane = model.resolve(&args.pane)?;
        model.is_shown(pane).map(|()| pane)
    })?;
    if args.again == Some(true) {
        if args.view.is_some() || args.program.is_some() || args.env.is_some() {
            let why =
                "`again` starts what ran there, so there is no `program`, no `view`, and no `env`";
            return refuse(Reason::InvalidParams, why);
        }
        let over = core.look(|model| model.over_in(pane));
        // When nobody knows it, the shell comes.
        if let Some(again) = over.and_then(|(over, _)| core.resumes.of(&over)) {
            start_again_in(core, pane, again).await?;
            return Ok(Nothing {}.into());
        }
    }
    let opening = Opening {
        app: None,
        view: args.view,
        program: args.program,
        env: args.env,
        task: None,
        after: match args.shell_after {
            Some(true) => After::Shell,
            Some(false) | None => After::Nothing,
        },
        begins: None,
        again: None,
    };
    start_in(core, pane, opening).await
}

/// The person sees it before they start it: a program can have named the command itself.
async fn pane_again(core: Arc<Core>, args: PaneAgain) -> Result<Answer<WhatAgain>, Refusal> {
    let terminal = core.look(|model| {
        let (pane, worker) = model.look(model.resolve(&args.pane)?)?;
        let Content::Terminal(terminal) = &pane.content else {
            return refuse(Reason::NoTerminal, "the pane has no terminal");
        };
        // Of a worker that cannot be used, nobody knows if the program runs. The window must not offer to start it.
        if !matches!(terminal.state, Life::Ended(_) | Life::Lost)
            && let Some(worker) = worker
        {
            model.usable(worker)?;
        }
        Ok(terminal.clone())
    })?;
    let command = core.resumes.of(&terminal).map(|again| again.line());
    if command
        .as_ref()
        .is_some_and(|line| room_of(line) > MOST_TEXT)
    {
        return refuse(Reason::NoRoom, "the command is too long to show");
    }
    let unknown = core.resumes.unknown(&terminal);
    let unknown = unknown.map(|option| crate::pick::harmless(&option));
    Ok(WhatAgain { command, unknown }.into())
}

/// Starts what ran in this pane, after it was lost.
pub async fn start_again_in(core: Arc<Core>, pane: PaneId, again: Again) -> Result<(), Refusal> {
    let opening = Opening {
        app: None,
        view: None,
        program: Some(again.command.clone()),
        env: None,
        task: None,
        after: again.after,
        begins: None,
        again: Some(again),
    };
    start_in(core, pane, opening).await.map(drop)
}

/// The shell of the user comes in the place of a program that ended, in a pane that was started for that. Not in a
/// hidden pane, where nobody waits for it. When none starts, the pane says how the program ended.
pub async fn shell_after(core: Arc<Core>, pane: PaneId) {
    let opening = Opening {
        app: None,
        view: None,
        program: None,
        env: None,
        task: None,
        after: After::Nothing,
        begins: None,
        again: None,
    };
    let is_shown = core.look(|model| model.is_shown(pane)).is_ok();
    if !is_shown || start_in(core.clone(), pane, opening).await.is_err() {
        core.learn(|model| model.no_shell(pane));
    }
}

/// Starts something in an empty pane, or in one whose program ended. Then the rows of that one stay above it.
async fn start_in(
    core: Arc<Core>,
    pane: PaneId,
    mut opening: Opening,
) -> Result<Answer<Nothing>, Refusal> {
    let Some((over, worker)) = core.look(|model| model.over_in(pane)) else {
        return open(core, opening, Model::empty, |draft, runs| {
            draft.model.fill(pane, runs, None)?;
            Ok((pane, Nothing {}))
        })
        .await;
    };
    let program = over.program;
    // The shell looks like a program that runs, so who gave a task to the one before hears it now or never.
    if opening.program.is_none() && opening.view.is_none() {
        tasks::agent_ended(&core, pane).await;
    }
    // Of one that is lost, the worker went too.
    let worker = worker.filter(|_| matches!(over.state, Life::Ended(_)));
    if let Some(worker) = &worker {
        let left = core.engine.leaves((worker.clone(), program));
        // Without its rows, the new one begins with an empty screen.
        opening.begins = timeout(PATIENCE, left).await.ok().and_then(Result::ok);
    }
    let over = Terminal {
        after: After::Nothing,
        ..over
    };
    let undo = |model: &mut Model, pane| {
        model.put_back(pane, &over);
        Ok(())
    };
    let place = core.look(|model| {
        let project = model.projects[model.project_with(pane).ok()?].id;
        Some((project, model.look(pane).ok()?.0.folder.clone()))
    });
    let answer = open(core.clone(), opening, undo, |draft, runs| {
        draft.model.fill(pane, runs, Some(program))?;
        Ok((pane, Nothing {}))
    })
    .await?;
    if let Some(link) = worker.and_then(|worker| core.link(&worker)) {
        tokio::spawn(leave(core, link, place, over));
    }
    Ok(answer)
}

/// Lets the worker forget a program that ended, after another one got its pane. When something that it started
/// still runs, it gets a hidden pane instead, so that nothing runs where nobody sees it.
async fn leave(core: Arc<Core>, link: Link, place: Option<(ProjectId, Text)>, over: Terminal) {
    let program = over.program;
    let until = Instant::now() + LEAVES;
    loop {
        match ending::running(&link, program).await {
            Ok(left) if left.is_empty() => {
                return drop(link.ask(Ask::Forget { program }).await);
            }
            // Such as a helper that ends a moment after its agent.
            Ok(_) if Instant::now() < until => sleep(ending::PAUSE).await,
            // Also when nobody knows.
            Ok(_) | Err(Trouble::NoAnswer | Trouble::Refused(_)) => {
                if let Some((project, folder)) = place {
                    let _ = core.act(|draft| draft.model.hide_left(project, folder, over));
                }
                return;
            }
            // The programs went with the worker.
            Err(Trouble::Gone | Trouble::NoWorker(_)) => return,
        }
    }
}

/// Opens a file in the Neovim of its folder, which starts when there is none. As for a terminal, the
/// pane is on disk first, and there is none when the file does not open.
async fn pane_edit(core: Arc<Core>, args: PaneEdit) -> Result<Answer<NewPane>, Refusal> {
    let row = args.row;
    let from = core.look(|model| model.resolve(&args.pane))?;
    let answer = edit(core.clone(), args).await?;
    if let Some(row) = row {
        let (from, editor) = the_editor_of(&core, &PaneRef::Id(from)).await?;
        let args = [from.0, row, answer.result.pane.0].map(Into::into);
        editor.asks_only("at_row", args.to_vec()).await?;
    }
    Ok(answer)
}

async fn edit(core: Arc<Core>, args: PaneEdit) -> Result<Answer<NewPane>, Refusal> {
    let file = PathBuf::from(OsString::from(args.file.clone()));
    if !file.is_absolute() {
        return refuse(Reason::InvalidParams, "`file` must be a whole path");
    }
    if args.line == Some(0) {
        return refuse(Reason::InvalidParams, "`line` counts from 1");
    }
    if args.column == Some(0) || args.column.is_some() && args.line.is_none() {
        return refuse(Reason::InvalidParams, "`column` counts from 1, in `line`");
    }
    if args.name.is_some() && args.reuse == Some(true) {
        let why = "`name` is for a new pane, and `reuse` can take one that is there";
        return refuse(Reason::InvalidParams, why);
    }
    let at = args.line.map(|line| (line, args.column.unwrap_or(1)));
    let (beside, folders) = core.look(|model| {
        let beside = model.resolve(&args.pane)?;
        Ok::<_, Refusal>((beside, model.folders_of(beside)?))
    })?;
    let root = root_of(folders, &file).await;
    let mut goes_to = GoesTo::NewPane;
    if args.reuse == Some(true) {
        goes_to = core.look(|model| model.place_for(beside, root.as_ref()))?;
    }
    if let GoesTo::Editor(pane) = goes_to {
        let (_, editor) = the_editor_of(&core, &PaneRef::Id(pane)).await?;
        let file = args.file;
        editor.types(pane, editor::Typed::File { file, at }).await?;
        core.person_types_in(pane);
        return Ok(NewPane { pane }.into());
    }
    let opening = OpenEditor {
        goes_to,
        root,
        file: args.file,
        at,
        name: args.name,
        direction: args.direction.unwrap_or(Direction::Right),
        shows: None,
    };
    open_editor(core, beside, opening).await
}

/// The same for a link, beside this pane. Gives the new pane and its tab.
pub async fn edit_beside(
    core: Arc<Core>,
    pane: PaneRef,
    file: Text,
    (line, column): (Option<u64>, Option<u64>),
) -> Result<(PaneId, Option<TabId>), Refusal> {
    let args = PaneEdit {
        pane,
        file,
        line,
        column,
        name: None,
        direction: None,
        reuse: None,
        row: None,
    };
    let NewPane { pane } = edit(core.clone(), args).await?.result;
    let tab = core.look(|model| model.tab_of(pane).map(|(project, at)| project.tabs[at].id));
    Ok((pane, tab.ok()))
}

/// The same in a new tab with a name.
pub async fn edit_in_tab(
    core: Arc<Core>,
    beside: PaneId,
    file: Text,
    name: &str,
) -> Result<(TabId, PaneId), Refusal> {
    let folders = core.look(|model| model.folders_of(beside))?;
    let opening = OpenEditor {
        goes_to: GoesTo::NewTab,
        root: root_of(folders, &path_of(&file)).await,
        file,
        at: Some((1, 1)),
        name: None,
        direction: Direction::Right,
        shows: None,
    };
    let NewPane { pane } = open_editor(core.clone(), beside, opening).await?.result;
    core.act(|draft| {
        let tab = draft.model.tab_of(pane).map(|(p, at)| p.tabs[at].id)?;
        draft.model.tab(tab)?.name = Some(name.to_owned());
        Ok((tab, pane))
    })
}

/// A new pane with an editor.
struct OpenEditor {
    goes_to: GoesTo,
    /// The folder of the project that its Neovim is for, or a worktree of a repository there.
    root: Option<Text>,
    /// Empty: text without a file.
    file: Text,
    at: Option<editor::At>,
    name: Option<Label>,
    direction: Direction,
    /// What `editor.lua` kept for its window.
    shows: Option<u64>,
}

/// Does `:split`, `:tabnew`, and the like, of the person in an editor. Gives the new pane, which has the keys.
pub async fn open_for_person(core: Arc<Core>, opens: editor::Opens) -> Result<PaneId, Refusal> {
    let beside = opens.beside;
    if let Some(used) = opens.uses
        && core.look(|model| model.beside(beside).contains(&used))
    {
        core.act(|draft| draft.model.focus(used))?;
        return Ok(used);
    }
    let (folders, own) = core.look(|model| {
        let own = match &model.look(beside)?.0.content {
            Content::Editor(editor) => editor.root.clone(),
            Content::Empty | Content::Terminal(_) | Content::View(_) | Content::Unknown(_) => None,
        };
        Ok::<_, Refusal>((model.folders_of(beside)?, own))
    })?;
    let root = match opens.shows {
        // It is in this Neovim.
        Some(_) => own,
        None => root_of(folders, &path_of(&opens.file)).await,
    };
    let opening = OpenEditor {
        goes_to: opens.side.map_or(GoesTo::NewTab, |_| GoesTo::NewPane),
        root,
        file: opens.file,
        at: None,
        name: None,
        direction: opens.side.unwrap_or(Direction::Right),
        shows: opens.shows,
    };
    let NewPane { pane } = open_editor(core.clone(), beside, opening).await?.result;
    core.act(|draft| draft.model.focus(pane))?;
    if opens.side.is_none() {
        core.shows_tab(core.look(|model| model.tab_of(pane).map(|(p, at)| p.tabs[at].id))?);
    }
    Ok(pane)
}

/// Does what a key or a command of the person in an editor calls. A new pane gets the keys. Gives a pane of the tab where
/// the person is then.
pub async fn call_for_person(
    core: Arc<Core>,
    command: String,
    args: Object,
) -> Result<PaneId, Refusal> {
    let pane = |of: &Object, name| of.get(name).and_then(serde_json::Value::as_u64).map(PaneId);
    let from = pane(&args, "pane").or(pane(&args, "from"));
    let result = core.call(&command, args).await?.result;
    if let Some(new) = pane(&result, "pane") {
        core.act(|draft| draft.model.focus(new))?;
    }
    let shown = result.get("tab").and_then(serde_json::Value::as_u64);
    let there = shown.and_then(|tab| {
        core.look(|model| model.panes_of(TabId(tab)))
            .ok()?
            .first()
            .copied()
    });
    there
        .or(from)
        .ok_or_else(|| Refusal::new(Reason::NoSuchPane, "there is no such pane"))
}

/// Gives a pane what a person typed before their window knew that they are there.
pub async fn types_there(
    core: &Arc<Core>,
    pane: PaneId,
    typed: editor::Typed,
    from: Arc<Stream>,
    bytes: usize,
) {
    let to = PaneRef::Id(pane);
    let done = match (editor_of(core, &to).await, typed) {
        (Ok(Some((_, editor))), typed) => return editor.types_from(pane, typed, from, bytes),
        (Ok(None), editor::Typed::Keys(names)) => {
            let keys = names.iter().filter_map(|name| name.parse().ok()).collect();
            type_into(core, &to, engine::Typed::Keys(keys))
                .await
                .map(drop)
        }
        (Ok(None), editor::Typed::Text { text, enter }) => {
            type_into(core, &to, engine::Typed::Text { text, enter })
                .await
                .map(drop)
        }
        (Ok(None), _) => Ok(()),
        (Err(refusal), _) => Err(refusal),
    };
    from.passed(bytes, done.err().map(|refusal| refusal.reason));
}

async fn open_editor(
    core: Arc<Core>,
    beside: PaneId,
    opening: OpenEditor,
) -> Result<Answer<NewPane>, Refusal> {
    let OpenEditor {
        goes_to,
        root,
        file,
        at,
        ..
    } = opening;
    let path = path_of(&file);
    let around = path.parent().unwrap_or(&path).as_os_str().to_owned();
    let folder = root.clone().unwrap_or_else(|| match around.is_empty() {
        true => core.home.clone().into_os_string().into(),
        false => around.into(),
    });
    let around = PathBuf::from(OsString::from(folder.clone()));
    let (command, login, mut notices) = editor::find(&core.login, &around).await?;
    let id = new_worker_id()?;
    let (pane, new_worker) = core.act(|draft| {
        let model = &mut draft.model;
        let like = model.neovim_for(beside, root.as_ref())?;
        let starts = like.is_none();
        let pane = match goes_to {
            GoesTo::Empty => model.still_empty(beside, folder)?,
            GoesTo::NewPane | GoesTo::Editor(_) => {
                model.split(beside, opening.direction, Some(folder), None)?
            }
            GoesTo::NewTab => {
                let project = ProjectRef::Id(model.tab_of(beside)?.0.id);
                model.new_tab(&project, None, folder, None)?.1
            }
        };
        if opening.name.is_some() {
            name(model, pane, opening.name)?;
        }
        let new = (command.clone(), root.clone());
        model.put_editor(pane, like, new, file.clone(), at)?;
        // A Neovim that runs has its worker already.
        let new_worker = match starts {
            true => Some(model.worker_for(pane, id)?),
            false => None,
        };
        Ok((pane, new_worker))
    })?;
    let opened = async {
        match new_worker {
            Some(worker) => start_neovim(&core, pane, worker, &login).await?,
            // The one that runs has the environment from its start.
            None => notices.clear(),
        }
        let Some((_, editor)) = editor_of(&core, &PaneRef::Id(pane)).await? else {
            return refuse(
                Reason::NoSuchPane,
                "the pane was ended before its file was open",
            );
        };
        Ok(editor
            .open(pane, file, at, root.is_none(), opening.shows)
            .await)
    };
    let opened = opened.await.unwrap_or_else(|why| Err(NotOpen::Ever(why)));
    match opened {
        Ok(said) => Ok(Answer {
            result: NewPane { pane },
            notices: notices.into_iter().chain(said).collect(),
        }),
        // A key can be the answer that its setup waits for.
        Err(NotOpen::Yet(refusal)) => {
            let why = format!("{}. The file is to open in pane {}", refusal.why, pane.0);
            refuse(refusal.reason, why)
        }
        Err(NotOpen::Ever(refusal)) => {
            // Its Neovim goes too when nothing else is in it.
            if core.look(|model| model.runs_editor(pane)) {
                let _ = close_editor(&core, pane, Unsaved::Keep).await;
            }
            if let Ok(Closed::Hidden) = core.act(|draft| draft.model.give_up(pane)) {
                let why = format!(
                    "{}. Its Neovim has other text that is not saved, or does not answer, so it \
                     stays in the hidden pane {}",
                    refusal.why, pane.0
                );
                return refuse(refusal.reason, why);
            }
            Err(refusal)
        }
    }
}

/// The folder that the Neovim of a file is for: the one of the project, or else its worktree of a repository there. Its
/// language servers start in it. `None`: they do not.
async fn root_of(folders: Vec<Text>, file: &Path) -> Option<Text> {
    match folder_around(folders.clone(), file).await {
        None => pick::changed::worktree(folders, file).await,
        found => found,
    }
}

/// The folder of a project that a file is in: the deepest one. A folder can have two names, by a link,
/// and must have one Neovim. So the real paths choose, and nobody sees them: the names stay as given.
async fn folder_around(folders: Vec<Text>, file: &Path) -> Option<Text> {
    let mut named = Vec::new();
    let mut resolved = Vec::new();
    for folder in folders {
        let path = PathBuf::from(OsString::from(folder.clone()));
        let real = real_path(&path).await;
        resolved.push((real.unwrap_or_else(|| path.clone()), folder.clone()));
        named.push((path, folder));
    }
    let deepest = |file: &Path, folders: &[(PathBuf, Text)]| {
        let around = folders.iter().filter(|(path, _)| file.starts_with(path));
        let deepest = around.max_by_key(|(path, _)| path.components().count());
        deepest.map(|(_, folder)| folder.clone())
    };
    // The folder, because the file need not exist.
    let Some(around) = real_path(file.parent().unwrap_or(file)).await else {
        return deepest(file, &named);
    };
    match deepest(&around, &resolved) {
        // Only the file itself can be a link into the project.
        None => deepest(&real_path(file).await?, &resolved),
        found => found,
    }
}

/// `None`: the system cannot say it, or not soon, as for a network drive that is gone.
async fn real_path(path: &Path) -> Option<PathBuf> {
    let path = path.to_owned();
    let asked = tokio::task::spawn_blocking(move || std::fs::canonicalize(path));
    timeout(REAL_PATH, asked).await.ok()?.ok()?.ok()
}

/// Starts the Neovim of a pane again, after the one before ended.
pub async fn start_again(core: &Arc<Core>, pane: PaneId) -> Result<(), Refusal> {
    let (login, _) = core.login.get().await;
    let id = new_worker_id()?;
    let worker = core.act(|draft| draft.model.worker_for(pane, id))?;
    start_neovim(core, pane, worker, &login).await
}

async fn start_neovim(
    core: &Arc<Core>,
    pane: PaneId,
    mut worker: WorkerId,
    login: &Environment,
) -> Result<(), Refusal> {
    let found = core.look(|model| match model.look(pane) {
        Ok((pane, _)) => match &pane.content {
            Content::Editor(editor) => Some((editor.clone(), pane.folder.clone())),
            Content::Empty | Content::Terminal(_) | Content::View(_) | Content::Unknown(_) => None,
        },
        Err(_) => None,
    });
    let Some((shown, folder)) = found else {
        return refuse(
            Reason::NoSuchPane,
            "the pane was ended before Neovim started",
        );
    };
    core.resumes
        .put(shown.program, Kept::new(Vec::new(), None, After::Nothing));
    let env = environment::for_editor(login, &core.starter);
    setup::file(&env).await;
    let mut tries = 1;
    loop {
        core.settled().await;
        let socket = core.starter.neovim_socket(&worker, shown.program);
        if std::os::unix::net::SocketAddr::from_pathname(&socket).is_err() {
            let why = format!("the path is too long for a socket: {}", socket.display());
            return refuse(Reason::System, why);
        }
        // One that was killed left it, when this one starts in its place.
        let _ = std::fs::remove_file(&socket);
        let start = Start {
            program: shown.program,
            command: shown.command.clone(),
            args: editor::arguments(&socket, shown.root.is_some()),
            folder: match shown.root {
                Some(_) => folder.clone(),
                None => core.home.clone().into_os_string().into(),
            },
            env: env.clone(),
        };
        let started = match core.link(&worker) {
            Some(link) => link.start(start, None).await,
            // It ended with its last program, since this pane got it.
            None => Err(Trouble::Gone),
        };
        match started {
            Ok(()) => {
                tokio::spawn(gives_rest(core.clone(), pane, env));
                return Ok(());
            }
            Err(Trouble::Gone) if tries < TRIES => {
                tries += 1;
                let id = new_worker_id()?;
                worker = core.act(|draft| draft.model.worker_for(pane, id))?;
            }
            Err(trouble) => return Err(trouble.into()),
        }
    }
}

/// A Neovim lives long. So one that began while the login shell was too slow gets the rest when that is there, and not
/// only the next one.
async fn gives_rest(core: Arc<Core>, pane: PaneId, given: Environment) {
    let Ok(Some((_, editor))) = editor_of(&core, &PaneRef::Id(pane)).await else {
        return;
    };
    core.login.is_read().await;
    let (login, _) = core.login.get().await;
    let news = environment::news(&given, &environment::for_editor(&login, &core.starter));
    if !news.is_empty() {
        editor.gets_environment(news).await;
    }
}

async fn pane_close(core: Arc<Core>, args: PaneClose) -> Result<Answer<ClosedPane>, Refusal> {
    let pane = core.look(|model| model.resolve(&args.pane))?;
    let panes = [vec![pane], args.with.unwrap_or_default()].concat();
    let busy = args.busy.unwrap_or(Busy::Hide);
    if busy != Busy::Hide {
        let way = in_the_way(&core, &panes).await?;
        let named = args.buffers.as_deref().unwrap_or_default();
        if way.stops(busy, named, args.seen.as_deref()) {
            let (files, buffers) = way.texts();
            return Ok(ClosedPane {
                closed: PaneClosed::Kept,
                panes: Some(panes),
                files,
                buffers,
                busy: Some(way.busy),
                why: Some(way.why),
            }
            .into());
        }
    }
    // Before the first one closes. Neovim looks again at each.
    if let (Some(_), Some(named)) = (&args.unsaved, &args.buffers)
        && let Ok(Some((_, editor))) = editor_of(&core, &PaneRef::Id(pane)).await
        && let Ok(texts) = editor.unsaved(&panes).await
        && texts.iter().any(|(buffer, _)| !named.contains(buffer))
    {
        let (buffers, files) = texts.into_iter().unzip();
        return Ok(ClosedPane {
            closed: PaneClosed::Kept,
            panes: Some(panes),
            files: Some(files),
            buffers: Some(buffers),
            busy: None,
            why: None,
        }
        .into());
    }
    let about = args.buffers.map_or(About::Shown, About::Named);
    let unsaved = match args.unsaved {
        None => Unsaved::Keep,
        Some(UnsavedText::Save) => Unsaved::Save(about),
        Some(UnsavedText::Drop) => Unsaved::Drop(about),
    };
    let closed = close(&core, panes, unsaved, busy).await?;
    let closed = match closed.first() {
        Some((_, Closed::Hidden)) => PaneClosed::Hidden,
        Some((_, Closed::Ended)) | None => PaneClosed::Ended,
    };
    Ok(ClosedPane {
        closed,
        panes: None,
        files: None,
        buffers: None,
        busy: None,
        why: None,
    }
    .into())
}

/// What a person must hear before panes end.
pub struct InTheWay {
    pub busy: Vec<PaneId>,
    /// Of each of them.
    pub why: Vec<String>,
    /// The buffers that are not saved, with their files.
    pub texts: Vec<(u64, String)>,
}

impl InTheWay {
    /// Whether text would be lost that nobody named.
    pub fn has_more_than(&self, named: &[u64]) -> bool {
        self.texts.iter().any(|(buffer, _)| !named.contains(buffer))
    }

    /// Whether nothing closes. `named`: the buffers whose text may go. `seen`: the panes that somebody knows to be busy.
    fn stops(&self, busy: Busy, named: &[u64], seen: Option<&[PaneId]>) -> bool {
        match busy {
            Busy::Hide => false,
            Busy::Ask => !self.busy.is_empty(),
            Busy::End => {
                let is_new = |seen: &[PaneId]| self.busy.iter().any(|pane| !seen.contains(pane));
                self.has_more_than(named) || seen.is_some_and(is_new)
            }
        }
    }

    pub fn texts(&self) -> (Option<Vec<String>>, Option<Vec<u64>>) {
        if self.texts.is_empty() {
            return (None, None);
        }
        let (buffers, files) = self.texts.iter().cloned().unzip();
        (Some(files), Some(buffers))
    }
}

/// Looks at these panes, and changes nothing.
pub async fn in_the_way(core: &Arc<Core>, panes: &[PaneId]) -> Result<InTheWay, Refusal> {
    let mut way = InTheWay {
        busy: Vec::new(),
        why: Vec::new(),
        texts: Vec::new(),
    };
    // One Neovim can have several of the panes, and says what is lost when all of them go.
    let mut asked: Vec<ProgramId> = Vec::new();
    for pane in panes {
        let editor = core.look(|model| match &model.look(*pane)?.0.content {
            Content::Editor(editor) => Ok::<_, Refusal>(Some((editor.program, editor.state))),
            _ => Ok(None),
        })?;
        let why = match editor {
            None => why_busy(core, *pane, panes).await?,
            Some((_, Life::Ended(_) | Life::Lost | Life::Ending)) => None,
            Some((_, Life::Starting | Life::Restarting { .. } | Life::StartingAgain)) => {
                Some("still starts".to_owned())
            }
            Some((program, Life::Running { .. })) if asked.contains(&program) => None,
            Some((program, Life::Running { .. })) => {
                asked.push(program);
                let own: Vec<_> = core.look(|model| {
                    let is_its = |id: &&PaneId| {
                        matches!(model.look(**id), Ok((pane, _))
                        if matches!(&pane.content, Content::Editor(one) if one.program == program))
                    };
                    panes.iter().filter(is_its).copied().collect()
                });
                let texts = match editor_of(core, &PaneRef::Id(*pane)).await? {
                    Some((_, editor)) => editor.unsaved(&own).await,
                    None => Ok(Vec::new()),
                };
                match texts {
                    Ok(texts) if texts.is_empty() => None,
                    Ok(texts) => {
                        let names: Vec<_> = (texts.iter())
                            .map(|(_, file)| match &file[..] {
                                "" => "a text without a name",
                                file => file,
                            })
                            .collect();
                        let why = format!("has text that is not saved: {}", names.join(", "));
                        way.texts.extend(texts);
                        Some(why)
                    }
                    Err(_) => Some("does not answer".to_owned()),
                }
            }
        };
        if let Some(why) = why {
            way.busy.push(*pane);
            way.why.push(why);
        }
    }
    Ok(way)
}

/// What a pane without an editor does, in words that go on after its name. `None`: it can end at once. `with`: all that
/// close.
async fn why_busy(core: &Core, pane: PaneId, with: &[PaneId]) -> Result<Option<String>, Refusal> {
    let helpers = core.look(|model| model.helpers_of(pane, with));
    let helpers = match helpers {
        0 => None,
        1 => Some("has a helper, which goes on".to_owned()),
        count => Some(format!("has {count} helpers, which go on")),
    };
    if !matches!(
        closing(core, pane, Unsaved::Keep, Busy::Ask).await?,
        Closing::Hide
    ) {
        return Ok(helpers);
    }
    let (status, has_task, program) = core.look(|model| {
        let status = (model.shown_statuses().into_iter()).find(|status| status.pane == pane);
        let program = match model.look(pane) {
            Ok((found, Some(worker))) => match &found.content {
                Content::Terminal(terminal) if terminal.interactive || model.rests(pane) => {
                    match terminal.state {
                        Life::Running { pid } => Some((worker.clone(), terminal.program, pid)),
                        _ => None,
                    }
                }
                _ => None,
            },
            _ => None,
        };
        let status = status.map(|status| status.reported.status);
        (status, model.has_open_task(pane), program)
    });
    let does = match status {
        Some(Status::Blocked { .. }) => "waits for you".to_owned(),
        Some(Status::Working) => "is working".to_owned(),
        _ if has_task => "has a task that is not done".to_owned(),
        _ => match running_in(core, pane, program).await {
            Some(does) => does,
            None => "still runs".to_owned(),
        },
    };
    Ok(Some(match helpers {
        Some(helpers) => format!("{does}, and {helpers}"),
        None => does,
    }))
}

/// The jobs of this pane that are not in front. What an agent starts for itself is mostly in its own group.
fn in_background(pid: u32, found: &Processes) -> impl Iterator<Item = &Process> {
    let others = found.processes.iter();
    others.filter(move |one| one.pid != pid && Some(one.group) != found.foreground)
}

/// Whether the program in front is the one that gave the pane its status, such as `claude` for `claude-code`. A shell can
/// have a status from before, of a program that is gone.
fn says_it(model: &Model, pane: PaneId, found: &Processes) -> bool {
    let is_shell = |pane: &Pane| match &pane.content {
        Content::Terminal(terminal) => terminal.interactive,
        _ => true,
    };
    if model.look(pane).is_ok_and(|(pane, _)| !is_shell(pane)) {
        return true;
    }
    let statuses = model.shown_statuses();
    let own = statuses.iter().find(|status| status.pane == pane);
    let Some(app) = own.and_then(|own| own.reported.app.as_deref()) else {
        return false;
    };
    let mut all = found.processes.iter();
    let front = all.find(|process| Some(process.pid) == found.foreground);
    front.is_some_and(|front| {
        let name = OsString::from(front.name.clone());
        let name = name.to_string_lossy();
        app.strip_prefix(&*name)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    })
}

/// What a person started in this pane, such as `runs npm`.
async fn running_in(
    core: &Core,
    pane: PaneId,
    shell: Option<(WorkerId, ProgramId, u32)>,
) -> Option<String> {
    let (worker, program, shell) = shell?;
    let found = ending::inspect(&core.link(&worker)?, program).await.ok()?;
    let name_of = |process: &Process| {
        let name = OsString::from(process.name.clone());
        name.to_string_lossy().into_owned()
    };
    if core.look(|model| model.rests(pane) && says_it(model, pane, &found)) {
        let job = in_background(shell, &found).next()?;
        return Some(format!(
            "rests, and runs {} in the background",
            name_of(job)
        ));
    }
    let mut others = (found.processes.iter()).filter(|process| process.pid != shell);
    let first = others.clone().next();
    // Without one in front, it is a job in the background.
    let process = others
        .find(|process| Some(process.pid) == found.foreground)
        .or(first)?;
    Some(format!("runs {}", name_of(process)))
}

/// Whether the workers of these panes answer: else nobody can end what they have.
pub async fn answer(core: &Core, panes: &[PaneId]) -> Result<(), Refusal> {
    for pane in panes {
        let program = core.look(|model| match model.look(*pane) {
            Ok((found, Some(worker))) => match &found.content {
                Content::Terminal(terminal)
                    if !matches!(terminal.state, Life::Lost | Life::Ending) =>
                {
                    model.usable(worker)?;
                    Ok::<_, Refusal>(Some((worker.clone(), terminal.program)))
                }
                _ => Ok(None),
            },
            _ => Ok(None),
        })?;
        if let Some((worker, program)) = program
            && let Some(link) = core.link(&worker)
            && let Err(trouble @ (Trouble::NoAnswer | Trouble::NoWorker(_))) =
                ending::inspect(&link, program).await
        {
            return Err(trouble.into());
        }
    }
    Ok(())
}

/// Waits for them: nobody can end what is not there yet.
pub async fn have_started(core: &Core, panes: &[PaneId]) -> Result<(), Refusal> {
    let is_there = |model: &Model| {
        let mut all = panes.iter().filter_map(|pane| model.look(*pane).ok());
        !all.any(|(pane, _)| is_starting(&pane.content))
    };
    match timeout(START, core.until(is_there)).await {
        Ok(_) => Ok(()),
        Err(_) => Err(Trouble::NoAnswer.into()),
    }
}

/// Closes panes, each by the rule for what is in it: all of them, or none. Only with [`Busy::Hide`], all must be shown.
pub async fn close(
    core: &Arc<Core>,
    panes: Vec<PaneId>,
    unsaved: Unsaved,
    busy: Busy,
) -> Result<Vec<(PaneId, Closed)>, Refusal> {
    if busy == Busy::End {
        have_started(core, &panes).await?;
    }
    let mut closings = Vec::new();
    for pane in panes {
        closings.push((pane, closing(core, pane, unsaved.clone(), busy).await?));
    }
    let closed = closings.iter().map(|(pane, closing)| match closing {
        Closing::Hide => (*pane, Closed::Hidden),
        Closing::End(_) | Closing::Gone => (*pane, Closed::Ended),
    });
    let mut closed: Vec<_> = closed.collect();
    let still: Vec<_> = (closings.iter().zip(&closed))
        .filter(|((_, closing), _)| !matches!(closing, Closing::Gone))
        .map(|(_, closed)| *closed)
        .collect();
    let ending = core.act(|draft| draft.model.close(&still))?;
    // All of them start first, so that trouble with one leaves no other half closed.
    let ends: Vec<_> = (closings.iter().enumerate())
        .filter_map(|(at, (pane, closing))| match closing {
            Closing::End(wish) if ending.contains(pane) => Some((at, end(core, *pane, *wish))),
            Closing::End(_) | Closing::Hide | Closing::Gone => None,
        })
        .collect();
    for (at, ended) in ends {
        match ended.await? {
            Outcome::Ended { .. } => {}
            Outcome::Kept => closed[at].1 = Closed::Hidden,
        }
    }
    Ok(closed)
}

/// What closing a pane does with what is in it.
enum Closing {
    Hide,
    End(Wish),
    /// Neovim closed its window, and the pane went with it.
    Gone,
}

/// The one rule for what closing a pane does: what is in it decides. A worker that does not answer
/// in time leaves the pane hidden, because something can run in it.
async fn closing(
    core: &Core,
    pane: PaneId,
    unsaved: Unsaved,
    busy: Busy,
) -> Result<Closing, Refusal> {
    let state = core.look(|model| {
        if busy == Busy::Hide {
            model.is_shown(pane)?;
        }
        match &model.look(pane)?.0.content {
            Content::Editor(editor) => Ok::<_, Refusal>(Some(editor.state)),
            Content::Empty | Content::Terminal(_) | Content::View(_) | Content::Unknown(_) => {
                Ok(None)
            }
        }
    })?;
    if let Some(state) = state {
        let keeps = matches!(unsaved, Unsaved::Keep);
        return Ok(match state {
            Life::Ended(_) | Life::Lost | Life::Ending => Closing::End(Wish::Always),
            Life::Starting | Life::Restarting { .. } | Life::StartingAgain => Closing::Hide,
            Life::Running { .. } => match close_editor(core, pane, unsaved).await {
                Ok(editor::Closing::Closed) => Closing::Gone,
                // Also when Neovim does not answer: nobody knows then what it has.
                Ok(editor::Closing::Unsaved | editor::Closing::Runs) => Closing::Hide,
                // It could not be saved, and somebody wants to know why.
                Err(refusal) if !keeps => return Err(refusal),
                Err(_) => Closing::Hide,
            },
        });
    }
    let (terminal, worker) = core.look(|model| {
        let (pane, worker) = model.look(pane)?;
        match &pane.content {
            Content::Empty | Content::Editor(_) | Content::View(_) => Ok((None, None)),
            Content::Terminal(terminal) => Ok((Some(terminal.clone()), worker.cloned())),
            Content::Unknown(_) => refuse(Reason::System, "it has an unknown content"),
        }
    })?;
    let Some(terminal) = terminal else {
        return Ok(Closing::End(Wish::Always));
    };
    let rests = busy == Busy::Ask && core.look(|model| model.rests(pane));
    if busy == Busy::End {
        return Ok(Closing::End(Wish::Always));
    }
    let link = worker.and_then(|worker| core.link(&worker));
    let ends = |nothing_runs| match nothing_runs {
        true => Closing::End(Wish::Always),
        false => Closing::Hide,
    };
    Ok(match (terminal.state, link) {
        (Life::Lost | Life::Ending, _) | (Life::Ended(_), None) => ends(true),
        (Life::Starting | Life::Restarting { .. } | Life::StartingAgain, _)
        | (Life::Running { .. }, None) => ends(false),
        (Life::Running { .. }, Some(_)) if !terminal.interactive && !rests => ends(false),
        (Life::Running { pid }, Some(link)) => {
            match ending::inspect(&link, terminal.program).await {
                Ok(found) if shell::is_idle(pid, &found) => Closing::End(Wish::IfIdle { pid }),
                Ok(found) if rests && core.look(|model| says_it(model, pane, &found)) => {
                    ends(in_background(pid, &found).next().is_none())
                }
                Ok(_) | Err(_) => Closing::Hide,
            }
        }
        // Something that it started can go on.
        (Life::Ended(_), Some(link)) => match ending::running(&link, terminal.program).await {
            Ok(left) => ends(left.is_empty()),
            Err(trouble) => ends(matches!(trouble, Trouble::Gone)),
        },
    })
}

/// Closes the window of an editor that runs, unless that would lose something.
async fn close_editor(
    core: &Core,
    pane: PaneId,
    unsaved: Unsaved,
) -> Result<editor::Closing, Refusal> {
    match editor_of(core, &PaneRef::Id(pane)).await? {
        Some((_, editor)) => editor.close(pane, unsaved).await,
        None => refuse(Reason::NoSuchPane, "there is no such pane"),
    }
}

/// Longer than an end takes when the worker answers: 5 s for the programs, and then about 2 s to
/// kill them.
const END: Duration = Duration::from_secs(12);
const START: Duration = Duration::from_secs(5);
/// So long after its end, what a program started can still end by itself.
const LEAVES: Duration = Duration::from_secs(1);
const REAL_PATH: Duration = Duration::from_secs(1);
const SAVE: Duration = Duration::from_secs(5);

async fn pane_end(core: Arc<Core>, args: PaneEnd) -> Result<Answer<EndedPane>, Refusal> {
    let pane = core.look(|model| model.resolve(&args.pane))?;
    // Nobody can end what is not there yet.
    let started = core.until(|model| !model.look(pane).is_ok_and(|(p, _)| is_starting(&p.content)));
    if timeout(START, started).await.is_err() {
        return Err(Trouble::NoAnswer.into());
    }
    if core.look(|model| model.runs_editor(pane)) {
        let why = match close_editor(&core, pane, Unsaved::Keep).await? {
            editor::Closing::Closed => return Ok(EndedPane { left: Vec::new() }.into()),
            editor::Closing::Unsaved => {
                "the editor has text that is not saved. Save it with ':w', or drop it with ':q!'. \
                 To keep it as it is, close or hide the pane"
            }
            editor::Closing::Runs => "a program still runs in a terminal of this editor",
        };
        return refuse(Reason::Unsaved, why);
    }
    let is_ending = core.act(|draft| draft.model.end(pane))?.is_some();
    let ended = match is_ending {
        true => end(&core, pane, Wish::Always).await?,
        false => Outcome::Ended { left: Vec::new() },
    };
    let left = match ended {
        Outcome::Ended { left } => left,
        Outcome::Kept => Vec::new(),
    };
    Ok(EndedPane { left }.into())
}

/// Starts to end the program of a pane that the state has as ending. What this gives waits for the
/// end, and has what the system cannot end.
fn end(
    core: &Arc<Core>,
    pane: PaneId,
    wish: Wish,
) -> impl Future<Output = Result<Outcome, Refusal>> + use<> {
    let found = core.look(|model| {
        let (pane, worker) = model.look(pane).ok()?;
        match &pane.content {
            Content::Terminal(terminal) => Some((terminal.program, worker?.clone())),
            Content::Editor(editor) => Some((editor.program, worker?.clone())),
            Content::Empty | Content::View(_) | Content::Unknown(_) => None,
        }
    });
    let told = found.map(|(program, worker)| {
        let (tell, told) = oneshot::channel();
        // It goes on when nobody waits any more.
        tokio::spawn(ending::end(core.clone(), worker, program, wish, tell));
        told
    });
    let until = Instant::now() + END;
    let core = core.clone();
    async move {
        let nothing_left = Outcome::Ended { left: Vec::new() };
        let Some(told) = told else {
            return Ok(nothing_left);
        };
        let ended = async {
            match told.await {
                Ok(Ok(ended)) => Ok(ended),
                Ok(Err(Trouble::NoAnswer)) => Err(Trouble::NoAnswer.into()),
                // The connection ended, or somebody else ends it too.
                Ok(Err(_)) | Err(_) => {
                    core.until(|model| model.look(pane).is_err()).await;
                    Ok(nothing_left)
                }
            }
        };
        let ended = timeout_at(until, ended).await;
        ended.unwrap_or_else(|_| Err(Trouble::NoAnswer.into()))
    }
}

/// A server that just started reads the statuses from what the workers kept, so this waits for that.
async fn agent_list(core: Arc<Core>, _: Nothing) -> Result<Answer<Agents>, Refusal> {
    let all_read = async {
        let connecting = |worker: &Worker| worker.state == WorkerState::Connecting;
        core.until(|model| !model.workers.iter().any(connecting))
            .await;
        for terminal in core.look(Model::running) {
            let Some(link) = core.link(&terminal.0) else {
                continue;
            };
            let how = engine::How {
                before: 0,
                wrapped: Wrapped::Rows,
            };
            // The screen tells the link its status before it can be read, and the link answers after
            // it told the state. What fails here has no status to wait for.
            let _ = core.engine.read(terminal, how).await;
            let _ = link.programs().await;
        }
    };
    let notices = match timeout(PATIENCE, all_read).await {
        Ok(()) => Vec::new(),
        Err(_) => vec![
            "the server does not have all output of every terminal yet, so a status can be missing \
             or old"
                .to_owned(),
        ],
    };
    let mut agents = core.look(|model| {
        let hidden = model.projects.iter().filter(|one| !Hears::caller_of(one));
        let hidden: Vec<_> = hidden.map(|project| project.id).collect();
        let mut agents = model.agents();
        agents.retain(|agent| !hidden.contains(&agent.project));
        agents
    });
    if Caller::is_limited() {
        agents
            .iter_mut()
            .for_each(|agent| agent.status.reported.asks = None);
    }
    let result = Agents { agents };
    Ok(Answer { result, notices })
}

fn worker_list(draft: &mut Draft, _: Nothing) -> Result<Workers, Refusal> {
    let workers = draft.model.workers.clone();
    Ok(Workers { workers })
}

async fn worker_end(core: Arc<Core>, args: WorkerEnd) -> Result<Answer<EndedWorker>, Refusal> {
    let id = args.worker;
    let state = |model: &Model| {
        let found = model.workers.iter().find(|worker| worker.id == id);
        found.map(|worker| (worker.project, worker.state))
    };
    // A server that just started does not know yet whose it is.
    let known = core.until(|model| {
        let connecting = Some((None, WorkerState::Connecting));
        state(model) != connecting
    });
    if timeout(START, known).await.is_err() {
        return Err(Trouble::NoAnswer.into());
    }
    match core.look(state) {
        None => return refuse(Reason::NoSuchWorker, "there is no such worker"),
        Some((Some(project), _)) => {
            let why = format!(
                "the worker belongs to project {}. End its panes with: kea pane end",
                project.0
            );
            return refuse(Reason::InUse, why);
        }
        Some((None, _)) => core.look(|model| model.usable(&id))?,
    }
    let link = core.link(&id).ok_or(Trouble::Gone)?;
    let programs = link.programs().await?;
    for program in &programs {
        let pid = core.look(|model| model.process_of_other(&id, *program));
        editor::can_end(&core.starter.neovim_socket(&id, *program), pid).await?;
    }
    let until = Instant::now() + END;
    // All at the same time, because each can need the 5 seconds.
    let ends: Vec<_> = (programs.into_iter())
        .map(|program| {
            let (tell, told) = oneshot::channel();
            tokio::spawn(ending::end(
                core.clone(),
                id.clone(),
                program,
                Wish::Always,
                tell,
            ));
            told
        })
        .collect();
    let mut left = Vec::new();
    for told in ends {
        match timeout_at(until, told).await {
            Ok(Ok(Ok(Outcome::Ended { left: of_this }))) => left.extend(of_this),
            Ok(Ok(Ok(Outcome::Kept))) => {}
            Err(_) | Ok(Ok(Err(Trouble::NoAnswer))) => return Err(Trouble::NoAnswer.into()),
            // The worker went away, and its programs with it.
            Ok(Ok(Err(_)) | Err(_)) => {}
        }
    }
    Ok(EndedWorker { left }.into())
}

async fn server_show(core: Arc<Core>, _: Nothing) -> Result<Answer<ShownServer>, Refusal> {
    let (workers, workers_why, lingering) = match launch::way().await {
        Ok(way) => {
            let (workers, why) = match way {
                Way::Systemd => (WorkersAre::Systemd, None),
                Way::Launchd => (WorkersAre::Launchd, None),
                Way::Session { why } => (WorkersAre::Session, Some(why.to_owned())),
            };
            (workers, why, launch::lingering(way).await)
        }
        Err(why) => (WorkersAre::Unknown, Some(why), Lingering::Unknown),
    };
    let (environment, why) = match &*core.login.state() {
        State::NotRead | State::Reading => (EnvironmentIs::NotRead, None),
        State::Good(_) => (EnvironmentIs::Login, None),
        State::Failed(failure) => {
            let again = "Kea tries again when the next program starts";
            (
                EnvironmentIs::Own,
                Some(format!("{}. {again}", failure.why)),
            )
        }
        State::Again(failure) => {
            let again = "Kea tries again, for programs that start later";
            (
                EnvironmentIs::Own,
                Some(format!("{}. {again}", failure.why)),
            )
        }
    };
    let (claude, claude_why) = match core.claude() {
        Claude::Off => (ClaudeLink::Off, None),
        Claude::On(_) => (ClaudeLink::On, None),
        Claude::Failed(why) => (ClaudeLink::Failed, Some(why.clone())),
    };
    let shown = ShownServer {
        build: env!("CARGO_PKG_VERSION").to_owned(),
        process: std::process::id().to_string(),
        profile: core.starter.profile.clone(),
        folder: core.starter.folder.clone().into_os_string().into(),
        settings: core.settings.clone().into_os_string().into(),
        begun: core.begun,
        workers,
        workers_why,
        lingering,
        environment,
        why,
        claude,
        claude_why,
    };
    Ok(shown.into())
}

async fn server_stop(core: Arc<Core>, _: Nothing) -> Result<Answer<Nothing>, Refusal> {
    far::leaves(&core);
    // A disk that stands still must not keep the server for ever.
    let _ = timeout(SAVE, core.settled()).await;
    core.enter(Phase::Stopping);
    core.reaches(Phase::Closed).await;
    Ok(Nothing {}.into())
}

fn pane_hide(draft: &mut Draft, args: PaneHide) -> Result<Nothing, Refusal> {
    let pane = draft.model.resolve(&args.pane)?;
    draft.model.hide(pane)?;
    Ok(Nothing {})
}

fn pane_focus(draft: &mut Draft, args: PaneFocus) -> Result<Nothing, Refusal> {
    let mut pane = draft.model.resolve(&args.pane)?;
    if let Some(to) = args.to {
        pane = draft
            .model
            .toward(pane, to, args.count.unwrap_or(1) as usize)?;
    }
    draft.model.focus(pane)?;
    Ok(Nothing {})
}

fn pane_swap(draft: &mut Draft, args: PaneSwap) -> Result<Nothing, Refusal> {
    let pane = draft.model.resolve(&args.pane)?;
    let other = draft.model.toward(pane, args.to, 1)?;
    draft.model.swap(pane, other)?;
    Ok(Nothing {})
}

fn pane_move(draft: &mut Draft, args: PaneMove) -> Result<Nothing, Refusal> {
    let pane = draft.model.resolve(&args.pane)?;
    draft.model.move_to(pane, args.to)?;
    Ok(Nothing {})
}

fn pane_even(draft: &mut Draft, args: PaneEven) -> Result<Nothing, Refusal> {
    let pane = draft.model.resolve(&args.pane)?;
    draft.model.even(pane)?;
    Ok(Nothing {})
}

async fn tab_focus(core: Arc<Core>, args: TabFocus) -> Result<Answer<ShownPane>, Refusal> {
    let tab = core.look(|model| {
        if let Some(tab) = args.tab {
            return model.panes_of(tab).map(|_| tab);
        }
        let Some(from) = &args.from else {
            let why = "say which tab, because this is not a pane of Kea";
            return refuse(Reason::InvalidParams, why);
        };
        let (project, here) = model.tab_of(model.resolve(from)?)?;
        let len = project.tabs.len();
        let count = args.count.unwrap_or(1).max(1) as usize;
        let at = match args.to {
            None => here,
            Some(Beside::Next) => (here + count % len) % len,
            Some(Beside::Previous) => (here + len - count % len) % len,
            Some(Beside::First) => count.min(len) - 1,
            Some(Beside::Last) => len - 1,
        };
        Ok(project.tabs[at].id)
    })?;
    core.shows_tab(tab);
    Ok(ShownPane { tab }.into())
}

/// Whether nothing says that a program calls for an agent. Who is not known, or is on another computer, is no person. A
/// guard against mistakes, as [`resume::agent_that_calls`]: this one asks for the whole pane, also behind a shell.
fn can_be_person(core: &Core) -> bool {
    if Caller::chain().is_empty() || resume::agent_that_calls(core).is_some() {
        return false;
    }
    let pane = crate::plugin::caller(core);
    !pane.is_some_and(|pane| core.look(|model| model.says_status(pane)))
}

async fn page_show(core: Arc<Core>, args: PageShow) -> Result<Answer<Nothing>, Refusal> {
    let PageShow { page, account } = args;
    if account.is_some() {
        if matches!(&page[..], "board" | "settings") {
            return refuse(Reason::InvalidParams, format!("'{page}' has no accounts"));
        }
        // What the person presses there acts with it, so they must know which one it is.
        if !can_be_person(&core) {
            let why = "only the person switches the account of a page. An agent names one to the commands of the \
                       plugin, such as with `--account`";
            return refuse(Reason::InvalidParams, why);
        }
    }
    let has_page = |view: &PluginView| view.plugin == page && view.page.is_some();
    let is_there = matches!(&page[..], "board" | "settings")
        || core.look(|model| model.views.iter().any(has_page));
    if !is_there {
        let why = format!(
            "no plugin '{page}' with a page is on this computer. The others are 'board' and 'settings'"
        );
        return refuse(Reason::InvalidParams, why);
    }
    core.shows_page(Some(page), account);
    Ok(Nothing {}.into())
}

async fn page_close(core: Arc<Core>, _: Nothing) -> Result<Answer<Nothing>, Refusal> {
    core.shows_page(None, None);
    Ok(Nothing {}.into())
}

fn pane_show(draft: &mut Draft, args: PaneShow) -> Result<ShownPane, Refusal> {
    let beside = match (args.beside, args.direction) {
        (Some(beside), direction) => {
            let beside = draft.model.resolve(&beside)?;
            Some((beside, direction.unwrap_or(Direction::Right)))
        }
        (None, None) => None,
        (None, Some(_)) => {
            return refuse(Reason::InvalidParams, "`direction` needs `beside`");
        }
    };
    let pane = draft.model.resolve(&args.pane)?;
    let tab = draft.model.show(pane, beside)?;
    Ok(ShownPane { tab })
}

fn pane_resize(draft: &mut Draft, args: PaneResize) -> Result<Resized, Refusal> {
    let pane = draft.model.resolve(&args.pane)?;
    let moved = (draft.model).resize(pane, args.direction, args.by)?;
    Ok(Resized { moved })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_rows_are_kept_when_not_all_fit() {
        let rows = || ["old", "a \"b\"", "new"].map(str::to_owned).to_vec();
        // As JSON with a comma: 6, 10, and 6 bytes.
        for (room, kept) in [(22, 3), (21, 2), (16, 2), (15, 1), (5, 0)] {
            let mut lines = rows();
            assert_eq!(keep_newest(&mut lines, room), 3 - kept);
            assert_eq!(lines, rows()[3 - kept..]);
        }
    }
}
