//! The window: it draws the sidebar and the panes of a tab, and gives the keys to the pane that has the
//! focus.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use kea_client::dropped;
use kea_client::look::{Setting, word};
use kea_client::theme::{self, Colours};
use kea_client::words::{self, Caller};
use kea_client::{
    After, Cells, Content, Direction, EditorRoom, Exit, FooterWord, Goes, Harness, Label, Layout,
    Life, Look, MachineId, Notification, NotificationState, PaneId, PickSource, Profile, ProgramId,
    ProgramStatus, Project, ProjectId, ProjectKey, Question, QuestionId, Reason, Register,
    Reported, Section, Sender, Settings, Size, Tab, TabId, Text, look::ReduceMotion,
};
use kea_nvim::hints::Hint;
use kea_nvim::talk::Note;
use rune::text::{advance, measure};
use rune::{
    Anim, App, AppSpec, CloseResponse, Cursor, Cx, Drag, El, HelpLook, Icon, Ime, KeyEvent,
    KeyboardDispatch, Phase, PointerButton, PointerEvent, ResizeSync, TextStyle, Titlebar, Tx,
    WakeKey, WheelEvent, col, el, icon, row, spacer, text,
};
use rune_kit_core::diff::DiffState;
use serde_json::{Map, Value, json};
use tokio::sync::{oneshot, watch};

use crate::about::{self, About};
use crate::agent::{self, DOT, Files, Sign};
use crate::bottom::Bottom;
use crate::call::{self, Call};
use crate::choice::{self, Does, Empty};
use crate::closing::{self, Closes, Closing};
use crate::command::Action;
use crate::comment::{self, Writing};
use crate::copied::{self, Copied};
use crate::draw::rgb;
use crate::editor::card::{self, Heard};
use crate::editor::command;
use crate::editor::markdown;
use crate::editor::stream::{self, Asks};
use crate::editor::talk::Said;
use crate::editor::{Editor, Spot};
use crate::folders::{self, Folders, PickedFor};
use crate::follow::{self, Kept};
use crate::footer::{self, Says};
use crate::gallery::Gallery;
use crate::ground;
use crate::keys::{self, Typed, key, typed};
use crate::layout::{self, Border, EDGE, Move, OVER, Places, Rect, STEP, TITLE, has, place, round};
use crate::leader::{self, Leader, Press, Then};
use crate::link::{
    Answer, Copies, Ended, Fetch, Gets, Got, Server, Wake, Want, Work, about, clean, plain,
};
use crate::links::{Held, Pressed};
use crate::logos;
use crate::machine::{self, At, HERE, Machine, On, Others, Whence, works};
use crate::naming::{self, Naming, Renamed};
use crate::needs::{self, Needs};
use crate::new_project::{NewProject, Wrote};
use crate::notices::{self, For, Notices, Placed, Sent};
use crate::order::{Did, End, Order, Taken, To};
use crate::page::{self, Page};
use crate::pane::{Contact, INPUT_DROPPED, Pane};
use crate::panel::{self, Choice, Edit, Home, Lists, Panel, Reply};
use crate::plugin_page::{PageId, PluginPage};
use crate::running::{Running, What};
use crate::search::{self, Search};
use crate::shortcuts::{self, InList, Keys, Read, Runs};
use crate::sidebar::{self, Block, HeldOver, Landing, Shimmer, Sidebar, Standing, Waiting};
use crate::tasks::Tasks;
use crate::team::{self, LEAD};
use crate::terminal::{Mouse, Shows, Terminal, Took};
use crate::theme::{FONTS, Theme, look};
use crate::tools::{self, Names, Tool};
use crate::view::{View, Where, in_pane};

/// How often an agent gets Ctrl+U to empty its prompt: enough for 32 rows. More than it needs does nothing.
const ROWS_OF_A_PROMPT: usize = 64;

/// What is with a terminal pane whose program ended.
enum Over {
    /// A shell comes in a moment, by itself.
    Goes,
    /// Enter starts something. With how the program ended, for the person.
    Waits(String, Enter),
}

/// This command in rows of this width, and at most so many. A longer one loses its middle, and says how much.
fn in_rows(command: &str, width: f32, most: usize, cell: impl Fn(char) -> f32) -> Vec<String> {
    let rows = |line: &str| {
        let (mut rows, mut used) = (vec![String::new()], 0.0);
        for c in line.chars() {
            let wide = cell(c);
            if used + wide > width && used > 0.0 {
                rows.push(String::new());
                used = 0.0;
            }
            rows.last_mut().expect("it has one").push(c);
            used += wide;
        }
        rows
    };
    let all: Vec<char> = command.chars().collect();
    let room = (width / cell('m')) as usize * most;
    // Also not with letters that take no room.
    if all.len() <= room {
        let whole = rows(command);
        if whole.len() <= most {
            return whole;
        }
    }
    // Wide letters need more tries.
    let mut keeps = room.min(all.len());
    loop {
        let (begin, end) = (keeps.div_ceil(2), keeps / 2);
        let sign = format!(" … {} characters left out … ", all.len() - keeps);
        let begin: String = all[..begin].iter().collect();
        let end: String = all[all.len() - end..].iter().collect();
        let cut = rows(&(begin + &sign + &end));
        if cut.len() <= most || keeps == 0 {
            return cut;
        }
        keeps -= keeps.div_ceil(20);
    }
}

/// What Enter starts where a program ended.
#[derive(Clone, Copy, PartialEq)]
enum Enter {
    Shell,
    /// What ran there, when a restart took it away.
    Again,
}

/// Before a key at the bottom of a pane, and between it and what it does.
const KEYS: f32 = 16.0;
const KEY: f32 = 6.0;

/// A cursor that blinks stays on so long after a key, and then so long off and on, in seconds.
const STAYS: f64 = 0.6;
const BLINK: f64 = 0.53;
/// The keys that come back so soon were taken by the desktop and not by a person, in seconds.
const AWAY: f64 = 0.1;

/// A frame waits so long for the answer of the program to a key. Without this, a frame with nothing new
/// comes first, and the answer waits for the one after it.
/// The height of a row that a command line offers, for a trackpad.
const OFFER: f32 = 36.0;
const ANSWER: Duration = Duration::from_millis(8);
/// The window says that it connects only after this time, in seconds. Mostly it has done so before.
const SLOW: f64 = 0.3;
const NEEDS_PANE: &str = "This command needs a pane, and no pane has the keys.";
/// Above and below what stands at the bottom of a pane.
pub const NOTICE: f32 = 9.0;
/// The smallest window. A desktop that tiles its windows can make it narrower, and then the panes get all
/// of it, without the sidebar.
const LEAST: (f32, f32) = (480.0, 320.0);

pub static CROSS: Icon = Icon::svg(
    "cross",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m4 4 8 8M12 4l-8 8"/></svg>"#,
);

/// Between the name of a pane and what says that it is zoomed.
const ZOOMED: f32 = 14.0;
/// Between the title of a pane and what the header says beside it, and between its parts.
const BESIDE: f32 = 12.0;
/// What the buttons of the window leave of a narrow header for its title, and the least room for a folder in it.
const LEAST_TITLE: f32 = 150.0;
const LEAST_FOLDER: f32 = 60.0;
/// What a title keeps beside words about something wrong.
const LEAST_NAME: f32 = 30.0;
/// So far the mouse goes on a header before the window goes with it. Until then it is a click.
const MOVES: f32 = 4.0;

/// The timer for the footer's next minute, for the keys that wait, and below for a mouse that rests.
const MINUTE: WakeKey = WakeKey::new(1);
const ORDER: WakeKey = WakeKey::new(2);
const SEARCH: WakeKey = WakeKey::new(3);
const POINTS: WakeKey = WakeKey::new(4);
const SAID: WakeKey = WakeKey::new(5);
const PEEK: WakeKey = WakeKey::new(6);
const NEEDS: WakeKey = WakeKey::new(7);
const BOTTOM: WakeKey = WakeKey::new(8);
const COPIED: WakeKey = WakeKey::new(10);
pub const FRESH: WakeKey = WakeKey::new(9);
/// See [`Held::New`].
pub const LINKS: WakeKey = WakeKey::new(11);

pub struct Window {
    /// This one first.
    pub machines: Vec<Machine>,
    others: Others,
    /// Those whose files of what they had stay.
    kept_of: Vec<MachineId>,
    pub theme: Theme,
    shown: Shown,
    bottom: Bottom,
    /// The mouse is over the sidebar, and the person did not type since it moved there.
    is_at_sidebar: bool,
    /// Of the project that the person drags in the sidebar, while it would move.
    pub landing: Option<(ProjectKey, Landing)>,
    /// The same, of a drag that ended because the keys went, and when.
    cut: Option<((ProjectKey, Landing), f64)>,
    /// In the frame where the projects of the sidebar changed their order.
    pub glides: bool,
    /// The card beside the sidebar.
    pub peek: about::Peek,
    /// The agents that wait for the person, for the panel at the top right.
    pub needs: Needs,
    /// A person can take it away.
    has_sidebar: bool,
    /// Of each tab that has a zoomed pane.
    zooms: HashMap<On<TabId>, Zoom>,
    /// In seconds since 1970, as the footer counts.
    pub time: u64,
    /// The person's own folder, for the footer.
    home: Option<PathBuf>,
    pub shortcuts: Kept<Keys>,
    /// The same for the box of a new project, with its machine.
    pub draft_of_project: Option<(At, Wrote)>,
    /// What somebody wrote in the card and did not save, by its place. It goes with the window.
    pub drafts: HashMap<comment::Place, String>,
    /// The person looks at the comments that go out, or at what a review can show, or chose just now.
    pub sends: Option<(At, Answer)>,
    /// A command in the keys file that the server does not have.
    wrong_key: Option<String>,
    /// What is wrong with a logo of the person.
    wrong_logo: Option<String>,
    pub settings: Kept<Settings>,
    colours: Kept<Colours>,
    pub changes: Changes,
    pub paths: Paths,
    /// The tab with the settings, while it is open. It stays when the person goes to another tab.
    pub page: Option<Page>,
    /// The same for the tab with the tasks.
    pub tasks: Option<Tasks>,
    /// Why something that a key called did not work.
    failed: (mpsc::Sender<String>, mpsc::Receiver<String>),
    /// The same while no pane has the keys, in cards like the notes of a pane.
    said: RefCell<Said>,
    /// Which notifications have a card here.
    notices: Notices,
    pub hears: Hears,
    /// The last text that somebody looked for in files. It is there again, and the first letter replaces it.
    pub sought: String,
    clicked: Clicked,
    order: Order,
    /// What closes for good now, or waits until the window can ask about it.
    pub closings: Vec<Closing>,
    /// When the person last clicked to close a row.
    pub clicked_close: Option<f64>,
    /// `None`: a pane with a program has the keys, or there is no pane.
    empty: Option<Empty>,
    moving: Moving,
    pub renamed: Renamed,
    /// The panes of the tab that have a terminal or an editor.
    pub running: Vec<Running>,
    /// Those that this window showed, also in other tabs.
    pub views: Vec<View>,
    /// For a view that has none any more.
    pub no_diff: DiffState,
    /// Those that a server has, or had.
    pub plugin_pages: Vec<PluginPage>,
    /// The names of all that a person switched to. It only grows.
    pub accounts: Vec<String>,
    /// The menu with the accounts of the shown page is open, at this line.
    pub accounts_at: Option<usize>,
    pub view_numbers: u64,
    /// A key of a plugin brought the person here, and is still held. A field does not get its repeats.
    pub is_by_key: bool,
    /// The size of the window, and the pixels of a point. `None` until the first layout.
    size: Option<((f32, f32), f32)>,
    /// The window has the focus of the system.
    is_in_front: bool,
    /// The panes whose agent ended its work, and that the person saw. They have no green dot.
    seen: HashSet<On<PaneId>>,
    /// This question opens as soon as the keys are in its pane.
    opens: Option<On<Question>>,
    /// The person typed in this pane last, and did not end the line with Enter.
    half_line: Option<On<PaneId>>,
    /// The person went away from this one last, without an answer.
    left: Option<On<QuestionId>>,
    /// The terminal under files that somebody drags from another program.
    dragged_over: Option<On<PaneId>>,
    /// The files that go to other machines now.
    copying: Vec<Copying>,
    /// The files on their way here, for links.
    fetching: Vec<Fetching>,
    /// The pane that last heard that it has the keys.
    entered: Option<On<PaneId>>,
    /// The word that says that Kea copied, while it is there.
    copied: Option<Copied>,
    /// Where a button went down last, in the window. The word is there when nothing says a nearer place.
    pressed_at: (f32, f32),
    /// Text that an input method has not finished. Empty: none.
    pub composed: String,
    /// The last key, on the clock of the window. The cursor blinks from here.
    pub typed_at: f64,
    /// The part of a row that the wheel moved over the list of a command line.
    turned: f32,
    is_lit: bool,
    /// A machine that still connects has done so for [`SLOW`].
    is_slow: bool,
    /// The key of a link is held.
    pub holds_link: Held,
    /// The button went down on this link.
    pub on_link: Option<Pressed>,
}

/// The files of the person, each time that one changed.
pub struct Changes {
    /// Whose files they are.
    pub profile: Profile,
    pub wake: Wake,
    keys: mpsc::Receiver<Read>,
    /// With the theme that they name.
    settings: mpsc::Receiver<(Result<Settings, String>, Result<Colours, String>)>,
    logos: mpsc::Receiver<logos::Read>,
    /// To the server of each machine, for the programs there.
    look: watch::Sender<Look>,
}

/// Where these files are, on the machine of the window.
pub struct Paths {
    pub keys: PathBuf,
    pub settings: PathBuf,
}

/// The tab that the window shows. This is of the window alone: another one can show another tab.
/// `With` and `First` become `Tab` when there is such a tab. When it goes, `Tab` becomes the one that takes
/// its place in the project, or `First`. `Page` stays until the person goes elsewhere.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    /// The one that has this pane.
    With(On<PaneId>),
    /// The first one that there is, on the first machine that has one.
    First,
    /// The first one of this machine, whose last tab went. Never one of another machine by itself.
    FirstOf(At),
    Tab(On<TabId>),
    /// A page of the window, which no server knows.
    Page(Which, Before),
}

/// The pages that are a tab of this window alone.
#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub enum Which {
    Settings,
    Tasks,
    /// The view of a plugin.
    Plugin(PageId),
}

/// Where the person was before the page.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Before {
    machine: At,
    tab: Option<TabId>,
}

impl Before {
    fn tab(self) -> Option<On<TabId>> {
        self.tab.map(|tab| self.machine.on(tab))
    }
}

impl Shown {
    fn machine(self) -> At {
        match self {
            Shown::With(pane) => pane.machine,
            Shown::First => HERE,
            Shown::FirstOf(at) => at,
            Shown::Tab(tab) => tab.machine,
            Shown::Page(_, before) => before.machine,
        }
    }

    /// After a change of a server. `before`: what the machine of this tab had, when the window knew it.
    fn next(self, before: Option<&Work>, machines: &[Machine]) -> Shown {
        let at = self.machine();
        let now = machines[at.0].server.now();
        let mut tabs = now.into_iter().flat_map(|now| tabs(now));
        let found = match self {
            Shown::With(pane) => tabs.find(|tab| has(&tab.layout, pane.id)),
            Shown::First => return first(machines).map_or(self, Shown::Tab),
            Shown::FirstOf(_) => tabs.next(),
            Shown::Page(..) => return self,
            Shown::Tab(shown) => {
                // While its machine is away, the tab stays as it was.
                let Some(now) = now else { return self };
                if tabs.any(|tab| tab.id == shown.id) {
                    return self;
                }
                return match before.and_then(|before| neighbour(shown.id, before, now)) {
                    Some(tab) => Shown::Tab(at.on(tab)),
                    None => Shown::FirstOf(at).next(None, machines),
                };
            }
        };
        found.map_or(self, |tab| Shown::Tab(at.on(tab.id)))
    }
}

fn tabs(work: &Work) -> impl Iterator<Item = &Tab> {
    work.projects.iter().flat_map(|project| &project.tabs)
}

/// The first tab, in the order of the sidebar. A machine that still connects can have one before it.
fn first(machines: &[Machine]) -> Option<On<TabId>> {
    for (at, machine) in machines.iter().enumerate() {
        if matches!(machine.server, Server::Connecting(_)) {
            return None;
        }
        let tab = machine.server.now().and_then(|work| tabs(work).next());
        if let Some(tab) = tab {
            return Some(At(at).on(tab.id));
        }
    }
    None
}

/// The tab that is now where this one was in its project, or else the last one there.
fn neighbour(gone: TabId, before: &Work, now: &Work) -> Option<TabId> {
    let (project, at) = before.projects.iter().find_map(|project| {
        let at = project.tabs.iter().position(|tab| tab.id == gone)?;
        Some((project.id, at))
    })?;
    let project = now.projects.iter().find(|now| now.id == project)?;
    let tab = project.tabs.get(at).or(project.tabs.last())?;
    Some(tab.id)
}

/// Files that go to a pane of another machine.
struct Copying {
    /// It says how much is there.
    pane: On<PaneId>,
    /// For the person.
    says: String,
    /// On the clock of the window.
    since: f64,
    /// For [`SLOW`]. Mostly it is over before.
    is_slow: bool,
    percent: watch::Receiver<u64>,
}

/// A file on its way here, for a link.
struct Fetching {
    machine: At,
    file: PathBuf,
    done: oneshot::Receiver<Result<Got, String>>,
}

/// Whether one pane fills the tab. This is of the window alone, as the shown tab is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Zoom {
    #[default]
    Off,
    On(On<PaneId>),
}

impl Zoom {
    /// The person asks for the other one.
    fn turn(self, focus: Option<On<PaneId>>, count: usize) -> Zoom {
        match (self, focus) {
            (Zoom::Off, Some(pane)) => Zoom::On(pane).after(focus, count),
            (Zoom::Off, None) | (Zoom::On(_), _) => Zoom::Off,
        }
    }

    /// After a change of the tab, which has so many panes. It ends when the keys go to another pane, and
    /// when no other one is left.
    fn after(self, focus: Option<On<PaneId>>, count: usize) -> Zoom {
        match self {
            Zoom::On(pane) if focus == Some(pane) && count > 1 => self,
            Zoom::On(_) | Zoom::Off => Zoom::Off,
        }
    }
}

/// What hears a key before the program does. A command line of Neovim is not here: its keys go to the program. The leader opens the panel, and a choice there, Esc, or a
/// click elsewhere leads back.
pub enum Hears {
    Leader(Leader),
    Panel(Box<Panel>),
    /// The field for the name of a pane, in its title.
    Name(Box<Naming>),
    /// The card for a comment on lines of an editor.
    Comment(Box<Writing>),
    /// A field in the view of a plugin, by its name.
    Field(On<Where>, String),
    /// The field of a menu that is open there.
    Filter(On<Where>),
    /// The box for a new project, over the window.
    NewProject(Box<NewProject>),
    /// The question before something closes for good, over the window too.
    Closing(Box<closing::Asks>),
    /// An image of a pane, large over the window.
    Gallery(Box<Gallery>),
}

/// The border that a person moves. The window draws it where it will be, and the server hears of it
/// once, at the end. `No` becomes `Held`, that becomes `Sent` or `No`, and `Sent` becomes `No`.
enum Moving {
    No,
    /// Somebody drags it. The border is as it was at the start.
    Held(Border, Move),
    /// Until the tab has it, or the server refused.
    Sent(Move, Answer),
}

/// What is in the pane that has the keys.
enum In {
    Nothing,
    /// The server shows a program before it knows if it can start, and takes it away again when not.
    Starting,
    Program,
}

/// The pane that a person clicked. The window gives it the focus at once, and does not listen to what
/// the server says of the focus until it has the answer. Else keys could go to the pane before.
enum Clicked {
    No,
    Sent(On<PaneId>, Answer),
}

/// Also the name of the desktop entry and of its icon, and the ID of `Kea.app` (`justfile`, `Cargo.toml`). Kea v1
/// has `dev.oflabs.kea`, and both can be installed.
const APP_ID: &str = "dev.oflabs.kea.dev";

/// Until the window closes. It begins with the tab that has this pane, or with the first one. `machine`: that
/// of the pane, by its name in the settings. Without it, this one.
pub fn run(profile: Profile, machine: Option<&str>, pane: Option<PaneId>) -> Result<(), String> {
    // On Linux, the desktop finds the name and the icon of a window by this: the name of the entry that
    // `just install` writes.
    rune::set_app_id(APP_ID);
    let mut spec = AppSpec::without_init("Kea", (1000.0, 660.0), view);
    spec.poll = Some(poll);
    spec.fonts = FONTS;
    spec.min_size = Some(LEAST);
    // A key goes to the program when it comes, and not with the next frame.
    let app = App::new(spec).keyboard_dispatch(KeyboardDispatch::Immediate);
    // On a Mac, Rune else draws inside the resize that a window manager makes, and the system shows that
    // frame only after the event. A second resize before that can wait a second for a free drawable.
    let app = app.resize_sync(ResizeSync::Off);
    // The window has no bar of the system. On a Mac, its buttons are at the top left, level with the words of the headers.
    let bar = Titlebar::new(TITLE)
        .traffic_lights(16.0, 15.0)
        .own_frame(true);
    let app = app.titlebar(bar);
    let handle = app.handle();
    let wake: Wake = Arc::new(move || {
        handle.update_urgent(|_, _| {});
    });
    let (read, keys) = shortcuts::follow(&profile, wake.clone())?;
    let shortcuts = Kept::new(read, shortcuts::start);
    let of = profile.clone();
    let themes = profile.themes()?;
    let mut name = Settings::default().theme;
    let read = move |path: &Path| {
        let settings = read_settings(path, &of);
        // With wrong settings, the theme from before is still followed.
        if let Ok(settings) = &settings {
            name.clone_from(&settings.theme);
        }
        let theme::Read { colours, files, .. } = theme::read(&themes, &name);
        ((settings, colours), files)
    };
    let ((read, colours), settings) = follow::follow(profile.settings()?, read, wake.clone());
    let paths = Paths {
        keys: profile.keys()?,
        settings: profile.settings()?,
    };
    let colours = Kept::new(colours, Colours::of_kea);
    let (tell_look, looks) = watch::channel(look(&colours.now));
    let (own, logos) = logos::follow(&profile, wake.clone())?;
    let wrong_logo = own.show();
    let changes = Changes {
        wake: wake.clone(),
        profile: profile.clone(),
        keys,
        settings,
        logos,
        look: tell_look,
    };
    let settings = Kept::new(read, Settings::default);
    if machine.is_some() {
        // Else a file that is wrong would look like one without this machine.
        kea_client::Machine::all(&profile)?;
    }
    let (machines, others) = machine::open(profile, &looks, &wake)?;
    let at = match machine {
        None => HERE,
        Some(name) => {
            // Another one can have the name of this one.
            let mut others = machines.iter().skip(1);
            let at = others.position(|machine| machine.name == name);
            At(1 + at.ok_or_else(|| format!("no machine '{name}' is in the settings"))?)
        }
    };
    let mut window = Window::new(
        (machines, others),
        pane.map_or(Shown::First, |pane| Shown::With(at.on(pane))),
        shortcuts,
        (settings, colours),
        changes,
        paths,
    );
    window.wrong_logo = wrong_logo;
    #[cfg(not(feature = "timing"))]
    let app = app.on_frame_drawn(|_| crate::glide::drawn());
    #[cfg(feature = "timing")]
    let app = crate::timing::watch(app);
    // Rune reads arguments of its own if it gets none here.
    app.args([])
        .with_state(window)
        .on_key_capture(on_key)
        .on_ime(on_ime)
        .on_modifiers(|s: &mut Window, held: rune::Mods, tx: &mut Tx| s.holds(held, tx))
        // The key that changes a setting can still be down.
        .on_close_request(|s: &mut Window, _: &mut Tx| {
            s.save_setting();
            CloseResponse::Close
        })
        // Else a key after the way back to the window would still be Kea's.
        .on_focus(|s: &mut Window, has: bool, tx: &mut Tx| {
            #[cfg(all(feature = "timing", target_os = "linux"))]
            crate::timing::press::system::focus(has);
            s.fronts(has, tx);
            s.keeps_drag(has, tx.clock());
            // The key can go up in another window.
            s.save_setting();
            // Somebody can type in another window meanwhile.
            s.entered = None;
            s.enter();
            // An open panel stays.
            if !has && matches!(s.hears, Hears::Leader(_)) {
                s.hears = Hears::Leader(Leader::Off);
            }
        })
        .run();
    Ok(())
}

/// A file that is not there is an empty one.
fn read_settings(path: &Path, profile: &Profile) -> Result<Settings, String> {
    let name = path.file_name().unwrap_or_default().display();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Cannot read {name}: {e}")),
    };
    Settings::read(&text, profile).map_err(|why| format!("{name}, {why}"))
}

/// Takes what is new, before each frame. So a program that writes a lot costs one update for each
/// frame.
fn poll(s: &mut Window, now: f64, tx: &mut Tx) -> bool {
    // Before the state: the link gives the state first and the answer after it. An answer that is
    // taken with the state of before would give the keys to the old pane for a frame.
    let shown = s.shown;
    let mut is_new = s.take_closings(now);
    let ended = s.order.settle(now);
    is_new |= s.settle() || ended.is_some();
    is_new |= s.look_at_copies(now);
    while let Ok(read) = s.changes.keys.try_recv() {
        s.take_keys(read);
        is_new = true;
    }
    let commands = &mut s.machines[HERE.0].link.commands;
    if commands.has_changed().unwrap_or(false) {
        commands.mark_unchanged();
        s.check_keys();
        is_new = true;
    }
    while let Ok(why) = s.failed.1.try_recv() {
        s.complain(&clean(&why), now);
        is_new = true;
    }
    let has_hints = s.has_hints();
    let (closed, until) = s.said.get_mut().look(has_hints, now);
    is_new |= closed;
    if let Some(until) = until {
        tx.wake_at_key(SAID, until);
    }
    if let Some(word) = &s.copied {
        if now < word.until {
            tx.wake_at_key(COPIED, word.until);
        } else {
            s.copied = None;
            is_new = true;
        }
    }
    while let Ok(read) = s.changes.logos.try_recv() {
        s.wrong_logo = read.show();
        is_new = true;
    }
    while let Ok((settings, colours)) = s.changes.settings.try_recv() {
        s.colours.take(colours);
        s.take_settings(settings);
        is_new = true;
    }
    // Not what the person only looks at in the panel, or each program would draw itself again at each arrow.
    let look = look(&s.colours.now);
    (s.changes.look).send_if_modified(|before| {
        let is_new = *before != look;
        *before = look;
        is_new
    });
    if s.dress() {
        // All of the window at once. A fade would show parts of it in the look of before.
        tx.settle_keep_scroll();
        is_new = true;
    }
    s.glides = false;
    for at in (0..s.machines.len()).map(At) {
        let home = &mut s.machines[at.0].link.home;
        if home.has_changed().unwrap_or(false) {
            home.mark_unchanged();
            is_new = true;
        }
        let server = {
            // `Receiver::has_changed` would miss the last words of a connection that ended.
            let server = s.machines[at.0].link.server.borrow_and_update();
            server.has_changed().then(|| server.clone())
        };
        is_new |= server.is_some();
        // The last words of a link that the window closed.
        let server = server.filter(|_| s.machines[at.0].server != Server::Left);
        if let Some(server) = server {
            s.follow(at, server, now);
        }
    }
    if is_new {
        s.meet_computers(now);
    }
    if s.glides {
        // Else only what an input changed moves.
        tx.animated();
    }
    // Only now: between an answer and its state, the keys seem to be in the pane from before.
    if is_new {
        s.keep_zoom();
        s.keep_empty(now);
    }
    is_new |= s.keep_naming();
    is_new |= s.is_comment_saved();
    is_new |= s.take_new_project(tx);
    if let Some((end, kept, did)) = ended {
        let machine = match &end {
            End::Goes(machine, ..) => Some(*machine),
            _ => None,
        };
        s.arrive(end, kept, tx);
        // A folder that became a project, whose orchestrator did not start.
        if let Some(machine) = machine {
            s.agent_did_not_start(Harness::Claude, machine, &did, tx);
            s.open_linked(machine, &did, tx);
        }
    }
    is_new |= s.goes(tx);
    is_new |= s.look_at_gallery(now, tx);
    s.open_asked(tx);
    is_new |= s.open_fetched(tx);
    is_new |= s.draws_links(now);
    is_new |= s.peek.look(now, |row| about::read(&s.machines, row));
    is_new |= s.open_question(tx);
    is_new |= s.take_search(now, tx);
    is_new |= s.take_folders(now, tx);
    s.reveal(shown, tx);
    let (changed, next) = s.order.look(now);
    is_new |= changed;
    if let Some(next) = next {
        tx.wake_at_key(ORDER, next);
    }
    let ending = s.ending();
    for terminal in &mut s.running {
        is_new |= terminal.take(&s.theme, now);
        let (changed, next) = terminal.wait(ending.contains(&terminal.id), has_hints, now);
        is_new |= changed;
        if let Some(next) = next {
            tx.wake_at(next);
        }
    }
    is_new |= s.take_notices(tx);
    is_new |= s.take_tasks();
    is_new |= s.take_pages();
    is_new |= s.take_views(now, tx);
    // As Rune does with those of the system: in a frame, after this.
    #[cfg(feature = "timing")]
    crate::timing::wheel::waiting(now, |event, time| {
        s.replay(event, time, tx);
        // Rune draws after an event of its own, but not after one of these.
        is_new = true;
    });
    s.answer(tx);
    s.goes_to_chosen(tx);
    s.enter();
    let may_blink = s.settings.now.cursor.blink;
    let blinks = s.page_blinks() || s.focused().is_some_and(Running::blinks);
    let blinks = may_blink && blinks;
    let (is_lit, next) = blink(s.typed_at, now);
    if blinks {
        tx.wake_at(next);
    }
    let was_lit = std::mem::replace(&mut s.is_lit, is_lit || !blinks);
    let time = footer::time();
    let before = std::mem::replace(&mut s.time, time);
    let mut next = None;
    for since in s.counts_from() {
        let (minutes, left) = footer::minutes(since, time);
        is_new |= minutes != footer::minutes(since, before).0;
        next = Some(next.map_or(left, |next: u64| next.min(left)));
    }
    if let Some(left) = next {
        // With a key: else each look adds a timer for the same minute.
        tx.wake_at_key(MINUTE, now + left as f64);
    }
    let mut servers = s.machines.iter().map(|machine| &machine.server);
    let connects = servers.any(|server| matches!(server, Server::Connecting(_)));
    if connects && now < SLOW {
        tx.wake_at(SLOW);
    }
    let was_slow = std::mem::replace(&mut s.is_slow, connects && now >= SLOW);
    is_new |= s.look_at_done();
    is_new |= s.look_at_bottom(now, tx);
    let (came, next) = s.needs.look(&s.machines, now);
    is_new |= came;
    if let Some(next) = next {
        tx.wake_at_key(NEEDS, next);
    }
    is_new || was_lit != s.is_lit || was_slow != s.is_slow
}

/// Whether a cursor that blinks is lit, and when that changes.
fn blink(typed_at: f64, now: f64) -> (bool, f64) {
    let start = typed_at + STAYS;
    if now < start {
        return (true, start);
    }
    let turn = ((now - start) / BLINK).floor();
    (turn % 2.0 == 1.0, start + (turn + 1.0) * BLINK)
}

/// The width of a character and the height of a row.
pub fn cell(font: TextStyle) -> (f32, f32) {
    let (_, height) = measure("M", &[], font, None);
    (advance("M", font), height)
}

/// A header with a click of its own is no part that Rune moves the window by.
fn move_window(_: &mut Window, drag: &mut Drag, tx: &mut Tx) {
    let has_moved = drag.dx.hypot(drag.dy) >= MOVES;
    if drag.phase == Phase::Move && has_moved && drag.data == 0.0 {
        drag.data = 1.0;
        tx.drag_window();
    }
}

/// The mouse on this element is for the grid of an editor.
fn hears(view: El, pane: On<PaneId>, spot: Spot, is_calm: bool) -> El {
    view.pointer_buttons([PointerButton::Primary, PointerButton::Middle])
        .on_drag(move |s: &mut Window, drag, tx| s.mouse(pane, spot, drag, tx))
        .on_wheel(move |s: &mut Window, event: WheelEvent, tx| {
            s.wheel(pane, Some(spot), &event, is_calm, tx)
        })
}

/// A pane that shows.
struct Stand<'a> {
    pane: &'a kea_client::Pane,
    place: Rect,
    /// See [`layout::rest`].
    rest: f32,
}

fn at(place: Rect) -> El {
    el().absolute(place.x, place.y).size(place.w, place.h)
}

/// The place of the panes in a window of this size: beside the sidebar, where there is room for it.
fn beside((w, h): (f32, f32), has_sidebar: bool) -> Rect {
    let x = match has_sidebar && w >= LEAST.0 {
        true => sidebar::WIDTH,
        false => 0.0,
    };
    let w = w - x;
    Rect { x, y: 0.0, w, h }
}

/// Where the sign of a title begins: above the text of a terminal, or beside the buttons of the window, which end here.
fn title_left(buttons: (f32, f32)) -> f32 {
    match buttons.0 > 0.0 {
        true => buttons.0 + 6.0,
        false => layout::INNER - OVER,
    }
}

/// The title bar of a pane, still empty. `buttons`: what those of the window take of it, at the left and the
/// right end.
pub fn bar(buttons: (f32, f32)) -> El {
    row()
        .w_full()
        .h(TITLE)
        .pl(title_left(buttons))
        // The cross ends at the edge, and not its box.
        .pr(layout::INNER - 8.0 + buttons.1)
        // As high as the header of the sidebar.
        .pb(layout::LINE)
        .items_center()
}

/// The button at the right end of a title bar.
pub fn cross(label: String, is_active: bool, theme: &Theme) -> El {
    el().key("close")
        .label(label)
        .size(layout::SMALL_BUTTON, layout::SMALL_BUTTON)
        .center()
        .hover_group()
        .radius(round::PART)
        .hover_fill(ground::hover(theme))
        // Under the mouse, or when it is the active one.
        .group_opacity(if is_active { 1.0 } else { 0.0 }, 1.0)
        .child(
            icon(&CROSS, layout::icon::SMALL)
                .color(rgb(theme.quiet))
                .group_color(rgb(theme.ink)),
        )
}

fn view(s: &Window, cx: &mut Cx<Window>) -> El {
    let theme = &s.theme;
    match s.settings.now.reduce_motion {
        ReduceMotion::System => {}
        ReduceMotion::On => cx.reduced_motion(true),
        ReduceMotion::Off => cx.reduced_motion(false),
    }
    // On a Mac, the system draws it.
    cx.help_look(
        HelpLook::system(true)
            .fill(rgb(theme.floats))
            .ink(rgb(theme.ink))
            .font(theme.font)
            .radius(round::CONTROL)
            .padding(10.0, 7.0),
    );
    // When a field goes away, the keys are for the pane, not for what stands beside the field.
    cx.no_focus_rescue();
    // Else a light desktop gives dark window buttons, on our dark surface.
    cx.caption_color(rgb(theme.ink));
    let (w, h) = cx.window_size();
    let area = beside((w, h), s.has_sidebar);
    // The buttons of the window, where the app has to leave room for them.
    let mut buttons = cx.chrome_insets();
    let has_sidebar = area.x > 0.0;
    let mut card = None;
    let sidebar = has_sidebar.then(|| {
        let listed = sidebar::listed(
            &s.machines,
            s.focus(),
            &s.bottom,
            &s.seen,
            s.is_slow,
            s.time,
        );
        let about = about::Card {
            machines: &s.machines,
            rows: &listed.rows,
            time: s.time,
            width: w,
        };
        let floats = theme.on(&theme.grounds.floats);
        card = about.view(&s.peek, |at| s.home_of(at), &floats);
        let sidebar = Sidebar {
            listed,
            leading: buttons.leading,
            tools: s.tools(),
            rings: s.rings(),
            trouble: s.trouble(),
            new_project: s.shortcuts.now.ways(Action::NewProject),
            height: h,
            landing: s.landing.as_ref().map(|(_, landing)| landing),
            is_dragging: (cx.active_app_drag())
                .is_some_and(|drag| drag.payload().downcast_ref::<ProjectKey>().is_some()),
            glides: s.glides,
            shimmer: Shimmer::new(cx.is_reduced_motion(), cx.unix_ms()),
        };
        let place = Rect {
            w: sidebar::WIDTH,
            h,
            ..Rect::default()
        };
        let own = theme.on(&theme.grounds.sidebar);
        let edge = at(Rect {
            w: place.w,
            ..place
        });
        let edge = ground::edged(edge, [false, true, false, false], &own);
        let ground = at(place).fill(rgb(own.sidebar)).child(sidebar.view(&own));
        let ground = ground
            .on_hover_change(|s: &mut Window, is_there, _: &mut Tx| s.is_at_sidebar = is_there);
        [ground, edge]
    });
    let shows = Shows {
        pane: None,
        theme,
        cell: cell(theme.mono),
        // Else an input method would still write into the terminal.
        has_keys: cx.window_focused()
            && matches!(s.hears, Hears::Leader(Leader::Off | Leader::Ended)),
        is_lit: s.is_lit,
        composed: &s.composed,
        is_calm: cx.is_reduced_motion(),
        rest: 0.0,
    };
    let over = match &s.hears {
        Hears::Leader(Leader::Waits(before)) => {
            let hints = leader::after(&s.shortcuts.now, before);
            Some(leader::hints(&hints, (w, h), theme))
        }
        Hears::Leader(Leader::Off | Leader::Ended) => {
            let hints = s.editor_hints();
            (!hints.is_empty()).then(|| leader::hints(&hints, (w, h), theme))
        }
        Hears::Name(_) | Hears::Comment(_) | Hears::Field(..) | Hears::Filter(_) => None,
        Hears::Panel(panel) => Some(panel.view((w, h), &theme.on(&theme.grounds.floats))),
        Hears::NewProject(dialog) => Some(dialog.view((w, h), s)),
        Hears::Closing(asks) => Some(asks.view((w, h), theme)),
        Hears::Gallery(gallery) => {
            let (scale, trailing) = (
                s.size.map_or(1.0, |(_, scale)| scale),
                cx.chrome_insets().trailing,
            );
            Some(gallery.view((w, h), scale, trailing, cx.is_reduced_motion(), theme))
        }
    };
    let own = &s.said;
    // Not over the cards of the pane in the same corner.
    let layout = s.layout();
    let mut panes = (layout.iter()).flat_map(|layout| place(layout, area).panes);
    let corner =
        panes.find(|(_, at)| (at.x + at.w, at.y + at.h) >= (area.x + area.w, area.y + area.h));
    let mut running = s.running.iter();
    let running = corner.and_then(|(pane, _)| running.find(|one| one.id == s.on(pane)));
    let taken = running.and_then(|running| running.says_now().place((w, h)));
    let said = (own.borrow_mut()).view(None, "Kea", (w, h), taken, theme);
    let said = said.filter(|_| !s.has_hints());
    let needs = s.needs.rows(&s.machines, &s.in_view());
    let keys = s.shortcuts.now.ways(Action::NextWaiting);
    let panes = (layout.as_ref()).map(|layout| s.zoomed(place(layout, area), area).panes);
    let below = (panes.iter().flatten())
        .find(|(_, at)| at.y <= area.y && at.x + at.w >= area.x + area.w)
        .map_or(area.h, |(_, at)| at.h);
    let here = s.shown.machine();
    let needs = needs::view(&s.machines, &needs, &keys, area, below, here, theme);
    let window = el()
        .w_full()
        .h_full()
        .clip_corners([0.0; 4])
        // A terminal does not fade between two screens, and a pane is there at once.
        .instant_changes()
        .hover_motion_within(Anim::INSTANT, Anim::INSTANT)
        .fill(rgb(theme.surface))
        .on_layout_tx(fit)
        .on_any_press(|s: &mut Window, _, at, tx| {
            s.pressed_at = (at.window_x, at.window_y);
            tx.live_only();
        })
        // A setting that a held key changes is written when the key is up.
        .on_key_up(|s: &mut Window, _, _| {
            s.save_setting();
            false
        })
        .children(sidebar.into_iter().flatten());
    let layout = s.layout();
    // Without the sidebar, the way back to it is at the left, and its buttons are at the right. They stand over the
    // header there, and it leaves them this room.
    let is_narrow = w < LEAST.0;
    let tools = (!has_sidebar).then(|| {
        let of_pane = layout.as_ref().and_then(|layout| {
            let panes = s.zoomed(place(layout, area), area).panes;
            let is_there = |at: &Rect| at.y == 0.0 && at.x + at.w >= w;
            panes
                .iter()
                .find(|(_, at)| is_there(at))
                .map(|(_, at)| at.w)
        });
        let room = match s.shown {
            Shown::Page(..) => w,
            _ => of_pane.unwrap_or(w),
        };
        let mut all = s.tools();
        // In a narrow pane, only the first ones: the panel has all the others.
        all.truncate(tools::fitting(room - LEAST_TITLE));
        let end = tools::width(all.len()) + STEP;
        let (first, left) = (buttons.leading + STEP, w - buttons.trailing - end);
        // There is no room for a sidebar in a narrow window, so there is no way back to it either.
        let toggle = (!is_narrow).then(|| {
            buttons.leading = first + layout::BUTTON;
            el().absolute(first, (TITLE - layout::BUTTON) / 2.0)
                .child(tools::toggle(theme))
        });
        buttons.trailing += end;
        let all = tools::view(
            &all,
            left,
            w,
            Names::Below,
            &theme.on(&theme.grounds.sidebar),
        );
        let all = el().absolute(left, (TITLE - tools::SIZE) / 2.0).child(all);
        let both = el().absolute(0.0, 0.0).size(0.0, 0.0);
        both.children(toggle).child(all)
    });
    // What the window's own buttons take of a title here.
    let taken = |place: &Rect| {
        let taken = |is_there, buttons| {
            if place.y == 0.0 && is_there {
                buttons
            } else {
                0.0
            }
        };
        (
            taken(place.x == 0.0, buttons.leading),
            taken(place.x + place.w >= w, buttons.trailing),
        )
    };
    // The same header where there is no pane.
    let empty = || {
        let place = Rect { h: TITLE, ..area };
        let name = s.project().map(|(project, _)| &project.id.name[..]);
        let name = text(name.unwrap_or("Kea").to_owned()).font(theme.medium);
        let bar = bar(taken(&area)).window_drag();
        let name = name.color(rgb(theme.ink)).nowrap().ml(OVER);
        at(place).child(bar.child(name).children(s.wrong(f32::MAX)))
    };
    let page = match (s.shown, &s.page, &s.tasks) {
        (Shown::Page(Which::Settings, _), Some(page), _) => {
            Some(s.page_view(page, area, taken(&area), &shows))
        }
        (Shown::Page(Which::Tasks, _), _, Some(page)) => {
            let is_24 = cx.uses_24_hour_time();
            Some(s.tasks_view(page, area, taken(&area), is_24))
        }
        (Shown::Page(Which::Plugin(page), _), ..) => {
            Some(s.plugin_page_view(page, area, taken(&area)))
        }
        _ => None,
    };
    let copied = s
        .copied
        .as_ref()
        .and_then(|word| Some(copied::view(word.at, s.room(word.of)?, theme)));
    if let Some(page) = page {
        return window
            .child(at(area).clip_corners([0.0; 4]).child(page))
            .children(tools)
            .children(card)
            .children(needs)
            .children(said)
            .children(s.view_float().into_iter().flatten())
            .children(copied)
            .children(over);
    }
    let Some(layout) = layout else {
        if let Some(machine) = s.has_nothing() {
            let name = s.name_elsewhere(machine);
            let start = choice::start(machine, name, over.is_none(), (area.w, area.h), theme);
            return window
                .child(at(area).child(start))
                .child(empty())
                .children(tools)
                .children(card)
                .children(needs)
                .children(said)
                .children(over);
        }
        let says = s
            .says()
            .map(|says| text(says).font(theme.font).color(rgb(theme.quiet)));
        return window
            .child(at(area).px(EDGE).center().children(says))
            .child(empty())
            .children(tools)
            .children(card)
            .children(needs)
            .children(said)
            .children(over);
    };
    let places = s.zoomed(place(&layout, area), area);
    // They have their places in the window, and are cut at the edges of the tab.
    let stands = s.stands(&places.panes);
    let floats = s.floats(&stands, area, &shows);
    let cards = s.cards(&stands, (w, h), &shows);
    let panes = stands.iter().map(|Stand { pane, place, rest }| {
        let shows = Shows {
            rest: *rest,
            ..shows
        };
        at(*place)
            .clip_corners([0.0; 4])
            .child(s.pane(
                pane,
                (place.w, place.h),
                place.y == 0.0,
                taken(place),
                &shows,
            ))
            .key(format!("pane-{}-{}", s.shown.machine().0, pane.id.0))
    });
    let borders = places.borders.iter();
    let lines = borders.map(|border| border.line);
    let lines = lines.map(|line| {
        let is_across = line.w > line.h;
        ground::edged(at(line), [is_across, false, false, !is_across], theme)
    });
    let grabs = places.borders.iter().map(|border| {
        let grabbed = border.clone();
        at(border.grab)
            .key(format!("border-{}", border.between.after.0))
            .cursor(match border.between.axis {
                kea_client::Axis::Row => Cursor::ResizeColumn,
                kea_client::Axis::Column => Cursor::ResizeRow,
            })
            .on_drag(move |s: &mut Window, drag, _| s.drag(&grabbed, drag))
    });
    window
        .children(panes)
        .children(lines)
        .children(grabs)
        .child(at(area).clip_corners([0.0; 4]).children(floats))
        .children(cards)
        .children(tools)
        .children(card)
        .children(needs)
        .children(said)
        .children(s.view_float().into_iter().flatten())
        .children(copied)
        .children(over)
}

/// The panes take the size of the window.
fn fit(s: &mut Window, [_, _, w, h]: [f32; 4], tx: &mut Tx) {
    // This frame has the new places. The next output draws the rows for them.
    tx.live_only();
    s.size = Some(((w, h), tx.scale()));
    s.resize();
}

fn on_key(s: &mut Window, event: &KeyEvent, tx: &mut Tx) -> bool {
    #[cfg(feature = "timing")]
    crate::timing::pressed(tx);
    s.peek.close();
    s.is_by_key &= tx.key_repeat();
    if matches!(s.hears, Hears::NewProject(_)) {
        // A field gets what this gives back, and nothing else under the box does.
        return s.key_in_new(event, tx.key_repeat(), tx);
    }
    if matches!(s.hears, Hears::Closing(_)) {
        s.key_in_closing(event, tx.key_repeat(), tx);
        // The system still gets its own, such as Cmd+Q.
        return !event.mods.logo;
    }
    if matches!(s.hears, Hears::Gallery(_)) {
        s.key_in_gallery(event, tx);
        return !event.mods.logo;
    }
    let press = Press {
        event,
        is_repeat: tx.key_repeat(),
        takes_text: s.takes_text(tx.clock()),
    };
    // The project comes, and this is for its pane.
    let is_early = s.folders().is_some_and(Folders::opens) && !press.is_repeat;
    if is_early && let Some(did) = typed(event).and_then(Did::typed) {
        s.does(did, tx);
        return true;
    }
    // One that types a character can be the letter of an answer.
    let does = key(event).filter(|key| key.types().is_none());
    let does = does.and_then(|key| s.shortcuts.now.in_list(&key));
    let leader = match &s.hears {
        Hears::Leader(leader) => leader.clone(),
        // The key that opened it is still held.
        Hears::Panel(panel) if press.is_repeat && panel.is_held(&event.key, does) => return true,
        Hears::Comment(writing) if press.is_repeat && writing.is_held(&event.key) => return true,
        Hears::Name(naming) if press.is_repeat && naming.is_held(&event.key) => return true,
        Hears::Field(..) | Hears::Filter(_)
            if press.is_repeat && (s.is_by_key || event.key == rune::Key::Enter) =>
        {
            return true;
        }
        Hears::Panel(_)
        | Hears::Name(_)
        | Hears::Comment(_)
        | Hears::Field(..)
        | Hears::Filter(_)
        | Hears::NewProject(_)
        | Hears::Closing(_)
        | Hears::Gallery(_) => Leader::Off,
    };
    let (leader, then) = leader.press(press, &s.shortcuts.now);
    // Only the keys of the window close the panel. The others are for its text field, as for that of a name.
    if matches!(
        s.hears,
        Hears::Panel(_)
            | Hears::Name(_)
            | Hears::Comment(_)
            | Hears::Field(..)
            | Hears::Filter(_)
            | Hears::NewProject(_)
    ) && then == Then::Program
    {
        return false;
    }
    s.hear(Hears::Leader(leader));
    match then {
        Then::Program => {}
        // The system still gets its own, such as Cmd+Q.
        Then::Nothing => return !event.mods.logo,
        Then::Does(call) => {
            s.does(Did::Chose(Choice::of(call)), tx);
            return true;
        }
    }
    match typed(event) {
        None => return false,
        Some(Typed::Copy) => s.copy(tx),
        // Nobody holds a key to answer a question.
        Some(Typed::Text(_) | Typed::Key(_)) if press.is_repeat && s.ignores(does) => {}
        // A key that is still held from before chooses nothing.
        Some(Typed::Text(_)) if press.is_repeat && s.asks() => {}
        Some(Typed::Paste) => {
            // The clipboard can be late, and the person elsewhere by then.
            let program = |s: &Window| s.focus().and_then(|pane| s.program_in(pane));
            let to = move |s: &Window| (s.focus(), s.empty.is_some(), program(s));
            let (machine, before) = (s.shown.machine(), (!s.order.waits()).then(|| to(s)));
            tx.read_clipboard(move |s: &mut Window, content, tx| {
                let (files, text) = (content.files(), content.text());
                // Files cannot wait until somebody knows the pane.
                let is_lost = before.map_or(!files.is_empty(), |before| before != to(s));
                if s.shown.machine() != machine || is_lost {
                    s.complain(INPUT_DROPPED, tx.clock());
                } else if !files.is_empty()
                    && let Some((Some(pane), false, _)) = before
                    && matches!(s.what(pane), Some(What::Terminal(_)))
                {
                    // Before the text: a file manager puts the names of the files there.
                    s.give_files(pane, files, tx.clock());
                } else if !text.is_empty() {
                    s.does(Did::Paste(text.to_owned()), tx);
                } else if let Some(image) = content.image() {
                    let pane = before.and_then(|(pane, ..)| pane);
                    s.paste_image(pane, image.png().to_vec(), tx.clock());
                }
            });
        }
        Some(Typed::Text(text)) => s.does(Did::Text(text), tx),
        Some(Typed::Key(kea_term::Key::ESCAPE)) if s.escapes_note() => {}
        Some(Typed::Key(key)) => s.does(Did::Key(key), tx),
    }
    true
}

fn on_ime(s: &mut Window, ime: &Ime, tx: &mut Tx) -> bool {
    match ime {
        Ime::Preedit(text, ..) => s.composed.clone_from(text),
        Ime::Commit(text) => {
            s.composed.clear();
            s.does(Did::Text(text.clone()), tx);
        }
        Ime::Enabled | Ime::Disabled => s.composed.clear(),
        Ime::Select(_) => return false,
    }
    true
}

impl Window {
    fn new(
        (machines, others): (Vec<Machine>, Others),
        shown: Shown,
        shortcuts: Kept<Keys>,
        (settings, colours): (Kept<Settings>, Kept<Colours>),
        changes: Changes,
        paths: Paths,
    ) -> Window {
        Window {
            shortcuts,
            drafts: HashMap::new(),
            draft_of_project: None,
            sends: None,
            wrong_key: None,
            wrong_logo: None,
            changes,
            paths,
            page: None,
            tasks: None,
            failed: mpsc::channel(),
            said: RefCell::default(),
            notices: Notices::default(),
            machines,
            others,
            kept_of: Vec::new(),
            theme: Theme::new(&settings.now, colours.now.clone()),
            colours,
            shown,
            bottom: Bottom::default(),
            is_at_sidebar: false,
            landing: None,
            cut: None,
            glides: false,
            peek: about::Peek::default(),
            needs: Needs::default(),
            has_sidebar: settings.now.sidebar.show,
            settings,
            zooms: HashMap::new(),
            time: footer::time(),
            home: std::env::home_dir(),
            hears: Hears::Leader(Leader::Off),
            sought: String::new(),
            order: Order::Direct,
            closings: Vec::new(),
            clicked_close: None,
            empty: None,
            moving: Moving::No,
            renamed: Renamed::No,
            running: Vec::new(),
            views: Vec::new(),
            no_diff: DiffState::default(),
            plugin_pages: Vec::new(),
            accounts: Vec::new(),
            accounts_at: None,
            view_numbers: 0,
            is_by_key: false,
            clicked: Clicked::No,
            size: None,
            is_in_front: true,
            seen: HashSet::new(),
            opens: None,
            half_line: None,
            dragged_over: None,
            copying: Vec::new(),
            fetching: Vec::new(),
            left: None,
            entered: None,
            copied: None,
            pressed_at: (0.0, 0.0),
            composed: String::new(),
            typed_at: 0.0,
            turned: 0.0,
            is_lit: true,
            is_slow: false,
            holds_link: Held::No,
            on_link: None,
        }
    }

    /// `None`: there is nothing to show, and [`Window::says`] has the reason.
    pub fn tab(&self) -> Option<&Tab> {
        let Shown::Tab(shown) = self.shown else {
            return None;
        };
        // Also as it was last: the panes keep their screens while the machine is away.
        let mut tabs = self.server().last().into_iter().flat_map(|work| tabs(work));
        tabs.find(|tab| tab.id == shown.id)
    }

    /// The same as its ID.
    pub fn at(&self) -> Option<On<TabId>> {
        self.tab().map(|tab| self.shown.machine().on(tab.id))
    }

    /// Of the machine whose tab the window shows.
    fn server(&self) -> &Server {
        &self.machines[self.shown.machine().0].server
    }

    /// A pane of the shown tab.
    pub fn on(&self, pane: &kea_client::Pane) -> On<PaneId> {
        self.shown.machine().on(pane.id)
    }

    /// The moments from which the window counts the minutes.
    fn counts_from(&self) -> Vec<u64> {
        let away = self
            .machines
            .iter()
            .filter_map(|machine| match machine.server {
                Server::Away { since, .. } => Some(since),
                _ => None,
            });
        away.chain(self.tasks_count_from()).collect()
    }

    /// What the program of this pane says that it does.
    pub fn agent(&self, pane: Option<On<PaneId>>) -> Option<&Reported> {
        let work = self.machines[pane?.machine.0].server.now()?;
        // Without its screen, nobody knows what the agent does now: the state is of before.
        let terminal = self.running.iter().find(|t| Some(t.id) == pane)?;
        if *terminal.contact() != Contact::Showing {
            return None;
        }
        let agent = work
            .statuses
            .iter()
            .find(|agent| Some(agent.pane) == pane.map(|pane| pane.id));
        agent.map(|agent| &agent.reported)
    }

    /// The name of a machine, when it is another one than that of the window.
    fn name_elsewhere(&self, machine: At) -> Option<&str> {
        (machine != HERE).then(|| &self.machines[machine.0].name[..])
    }

    pub fn home_of(&self, machine: At) -> Option<PathBuf> {
        match machine {
            HERE => self.home.clone(),
            At(at) => self.machines[at].link.home.borrow().clone(),
        }
    }

    /// The buttons of the window.
    fn tools(&self) -> Vec<Tool> {
        let one = |which: tools::Which| {
            let keys = self.shortcuts.now.ways_to(&which.calls());
            let mut ways = keys.split(", ");
            // The first one of a Mac, and the last one of the others.
            let way = match cfg!(target_os = "macos") {
                true => ways.next(),
                false => ways.last(),
            };
            let waits = match which {
                tools::Which::Notices => {
                    let mut all = self.notices();
                    let has_missed = all.any(|(at, one)| self.is_missed(at, one));
                    has_missed.then(|| "some that you did not see".to_owned())
                }
                tools::Which::Find
                | tools::Which::Tasks
                | tools::Which::Plugin(..)
                | tools::Which::Settings => None,
            };
            let is_shown = match (&which, self.shown_page()) {
                (tools::Which::Tasks, Some(Which::Tasks))
                | (tools::Which::Settings, Some(Which::Settings)) => true,
                (tools::Which::Plugin(own, _), Some(Which::Plugin(page))) => *own == page,
                _ => false,
            };
            Tool {
                which,
                keys: way.unwrap_or_default().to_owned(),
                waits,
                is_shown,
            }
        };
        let first = [
            tools::Which::Find,
            tools::Which::Notices,
            tools::Which::Tasks,
        ];
        let all = first.into_iter().chain(self.page_tools());
        all.chain([tools::Which::Settings]).map(one).collect()
    }

    /// What is wrong with a file of the person, for a header with so much room. The sidebar says it where it shows: it
    /// has room for all of the words.
    pub fn wrong(&self, room: f32) -> Option<El> {
        let (area, _) = self.area()?;
        if area.x > 0.0 {
            return None;
        }
        let wrong = footer::wrong(self.trouble()?, &self.theme.on(&self.theme.grounds.content));
        let wrong = row().gap(STEP).items_center().children(wrong);
        Some(wrong.ml(BESIDE).min_w(0.0).max_w(room.max(0.0)))
    }

    /// Beside the title of a pane, in so much `room` for both: how much the title gets, where the pane works, what it
    /// says of itself right behind the title, and the words of plugins at the right. What it says of itself and what is wrong always have room. For them, the words of
    /// plugins go first, then the folder, and then the title is cut.
    fn beside_title(
        &self,
        pane: &kea_client::Pane,
        title: &str,
        room: f32,
        theme: &Theme,
    ) -> (f32, Option<El>, Vec<El>, Vec<El>) {
        let is_active = Some(self.on(pane)) == self.focus();
        // Each digit has the same width, so that nothing moves while they change.
        let numbers = theme.font.features("'tnum' 1");
        let mut left = room;
        let mut says = Vec::new();
        for said in is_active.then(|| self.header_says()).into_iter().flatten() {
            let (said, color) = match said {
                Says::Words(words) => (words, theme.quiet),
                Says::Failed => ("The agent failed".to_owned(), theme.failed),
                Says::Mode(mode, word) => (word.to_owned(), mode.color(theme)),
            };
            left -= advance(&said, numbers).ceil() + BESIDE;
            let said = text(said).font(numbers).color(rgb(color)).ml(BESIDE);
            says.push(match left >= 0.0 {
                true => said.nowrap(),
                false => said.min_w(0.0).truncate(),
            });
        }
        let left_for_title = left.max(0.0);
        let title_width = advance(title, theme.medium).ceil();
        let least = left_for_title - title_width.min(LEAST_NAME) - BESIDE;
        if let Some(wrong) = is_active.then(|| self.wrong(least)).flatten() {
            let wants = self.trouble().map_or(0.0, |says| {
                DOT + STEP + advance(&says, theme.font).ceil() + BESIDE
            });
            let title_room = (left_for_title - wants).max(title_width.min(LEAST_NAME));
            return (title_room, Some(wrong), says, Vec::new());
        }
        left -= title_width + BESIDE;
        // The folder of the project says nothing new.
        let folder = self.folder_of(pane);
        let folder = folder.filter(|folder| folder != title && !self.is_of_project(folder));
        let folder = folder.filter(|_| left >= LEAST_FOLDER);
        let folder = folder.map(|folder| {
            let wide = (advance(&folder, theme.font).ceil() + BESIDE).min(left);
            left -= wide;
            let folder = text(folder).font(theme.font).color(rgb(theme.quiet));
            // The end of a folder says the most.
            folder.ml(BESIDE).max_w(wide - BESIDE).truncate_head()
        });
        // They get only what all the rest leaves.
        let words = is_active.then(|| footer::fitting(self.words(), left, theme));
        let words = words.unwrap_or_default();
        (left_for_title, folder, says, words)
    }

    /// Whether this is a folder of the project that shows.
    fn is_of_project(&self, folder: &str) -> bool {
        let home = self.home_of(self.shown.machine());
        let folders = self.project().map(|(project, _)| &project.id.folders);
        folders.into_iter().flatten().any(|own| {
            let own = std::ffi::OsString::from(own.clone());
            footer::in_home(&own.to_string_lossy(), home.as_deref()) == folder
        })
    }

    /// Where a program in this pane works, or the folder of its file.
    fn folder_of(&self, pane: &kea_client::Pane) -> Option<String> {
        let home = self.home_of(self.shown.machine());
        match &pane.content {
            Content::Editor(editor) if !editor.help => {
                let file = std::ffi::OsString::from(editor.file.clone());
                let folder = Path::new(&file).parent()?.to_str()?;
                (!folder.is_empty()).then(|| footer::in_home(folder, home.as_deref()))
            }
            Content::Terminal(_) => {
                let started = std::ffi::OsString::from(pane.folder.clone());
                let running = self.running.iter().find(|one| one.id == self.on(pane));
                let hosts = &self.machines[self.shown.machine().0].hosts;
                footer::folder(
                    running.map_or("", Running::folder),
                    &started.to_string_lossy(),
                    hosts,
                    home.as_deref(),
                )
            }
            _ => None,
        }
    }

    /// The name of the tab when the pane is alone there, or else its role, as in the sidebar.
    fn name_in_tab(&self, id: On<PaneId>) -> Option<String> {
        let (project, _) = self.project()?;
        let leads = project.id.orchestrator.map(|pane| project.machine.on(pane)) == Some(id);
        let of_tab = self.tab().filter(|_| self.count() == 1);
        let of_tab = of_tab.and_then(|tab| tab.name.clone());
        of_tab.or_else(|| leads.then(|| LEAD.to_owned()))
    }

    /// What the active pane says of itself in its header.
    fn header_says(&self) -> Vec<Says> {
        let focus = self.focus();
        let running = self.running.iter().find(|one| Some(one.id) == focus);
        match (self.says_question(), self.agent(focus)) {
            (Some(question), _) => vec![Says::Words(question)],
            (None, Some(agent)) if agent.status == ProgramStatus::Error => vec![Says::Failed],
            (None, Some(_)) => Vec::new(),
            (None, None) => {
                let says = running.and_then(Running::says).unwrap_or_default();
                let shown = focus.and_then(|pane| self.shown_pane(pane));
                let review = match shown.map(|pane| &pane.content) {
                    Some(Content::Editor(editor)) => editor.review.clone(),
                    _ => None,
                };
                review.map(Says::Words).into_iter().chain(says).collect()
            }
        }
    }

    /// Those of plugins, of the machine in front. Without a connection, nobody knows whether they are still true.
    fn words(&self) -> Vec<&FooterWord> {
        let mut words = self.said_on(self.shown.machine());
        words.retain(|word| word.ring.is_none());
        words
    }

    /// Those that show as a ring, of the machine of the window. So they stay when a project of another one is in front.
    fn rings(&self) -> Vec<FooterWord> {
        let words = self.said_on(HERE).into_iter();
        words.filter(|word| word.ring.is_some()).cloned().collect()
    }

    fn said_on(&self, machine: At) -> Vec<&FooterWord> {
        let work = self.machines[machine.0].server.now();
        let project = self.project().map(|(project, _)| project);
        let project = project.filter(|project| project.machine == machine);
        let project = project.map(|project| project.id.id);
        work.map_or(Vec::new(), |work| footer::said(&work.footer, project))
    }

    // ---- The notifications ----

    /// Those of all machines that nobody closed, the newest first.
    fn notices(&self) -> impl Iterator<Item = (At, &Notification)> {
        let all = self.machines.iter().enumerate().flat_map(|(at, machine)| {
            let work = machine.server.last().into_iter();
            work.flat_map(move |work| work.notifications.iter().map(move |one| (At(at), one)))
        });
        let is_there = |(_, one): &(At, &Notification)| one.state != NotificationState::Dismissed;
        let mut all: Vec<_> = all.filter(is_there).collect();
        all.sort_by_key(|(_, one)| std::cmp::Reverse(one.since));
        all.into_iter()
    }

    fn runs(&self, pane: On<PaneId>) -> bool {
        self.running.iter().any(|running| running.id == pane)
    }

    fn notification(&self, id: On<u64>) -> Option<&Notification> {
        let work = self.machines[id.machine.0].server.last()?;
        work.notifications.iter().find(|one| one.id == id.id)
    }

    /// Who says it, for a person.
    fn says_who(&self, at: At, one: &Notification) -> String {
        let pane = notices::pane(at, one).and_then(|pane| sidebar::find(&self.machines, pane));
        if let Some((_, pane)) = pane {
            return agent::title(pane, self.agent(Some(at.on(pane.id))));
        }
        let name = match &one.from {
            Sender::Pane { name, .. } => name.as_ref().map_or("a closed pane", Label::as_str),
            Sender::Plugin { name } => name,
            Sender::Kea { .. } => "Kea",
            Sender::Unknown => "a script",
        };
        name.to_owned()
    }

    /// The editor with the note of this notification, and the note.
    fn note_of(&self, at: At, one: &Notification) -> Option<(On<PaneId>, Note)> {
        let is_kea = matches!(one.from, Sender::Kea { .. });
        let key = one.key.as_ref().filter(|_| is_kea)?;
        self.running.iter().find_map(|running| match &running.what {
            What::Editor(editor) if running.id.machine == at => {
                let said = editor.said.borrow();
                let mut notes = said.notes().0.iter();
                let note = notes.find(|note| note.key(running.program.0) == *key)?;
                Some((running.id, note.clone()))
            }
            _ => None,
        })
    }

    /// Nobody saw it, and it has no card now.
    fn is_missed(&self, at: At, one: &Notification) -> bool {
        let shows = |pane: Option<On<PaneId>>, number| {
            let mut running = self
                .running
                .iter()
                .filter(|running| Some(running.id) == pane);
            running.any(|running| running.says_now().shows(number))
                || pane.is_none() && self.said.borrow().shows(number)
        };
        let mut placed = self.notices.placed.iter();
        let has_card = placed
            .any(|placed| placed.id == at.on(one.id) && shows(placed.pane, one.id))
            || match self.note_of(at, one) {
                Some((pane, note)) => shows(Some(pane), note.number),
                // Its editor can say it a moment later than the server.
                None => {
                    let is_kea = matches!(one.from, Sender::Kea { .. });
                    is_kea
                        && self.time < one.since + 2
                        && notices::pane(at, one).is_some_and(|pane| self.runs(pane))
                }
            };
        one.state == NotificationState::New && !has_card
    }

    fn sent(&self, placed: &Placed) -> Option<Sent> {
        let one = self.notification(placed.id)?.clone();
        Some(Sent {
            id: placed.id,
            who: self.says_who(placed.id.machine, &one),
            one,
            details: placed.details.clone(),
        })
    }

    /// Gives the cards what the servers say, and takes what came of the commands.
    fn take_notices(&mut self, tx: &mut Tx) -> bool {
        let asks = std::mem::take(&mut self.notices.asks);
        let before = asks.len();
        for (id, asks, mut answer) in asks {
            match (answer.take(), asks) {
                (None, asks) => self.notices.asks.push((id, asks, answer)),
                (Some(Ended::Did(result)), For::Does(nth, focus, since)) => {
                    self.mark(id.machine, &[id.id], Some(nth));
                    let pane = result.get("pane").and_then(Value::as_u64);
                    let pane = pane.map(|pane| id.machine.on(PaneId(pane)));
                    let place = pane.and_then(|pane| sidebar::find(&self.machines, pane));
                    // The person asked for it, so the keys go there. But a late answer takes them away from nothing
                    // that the person does meanwhile.
                    let is_idle =
                        self.typed_at <= since && self.focus() == focus && !self.order.waits();
                    if let Some((Waiting::Shown(tab, pane), ..)) = place
                        && is_idle
                    {
                        self.go(tab, Some(pane), tx);
                    }
                }
                (Some(Ended::Did(result)), For::Details) => {
                    let mut placed = self.notices.placed.iter_mut();
                    if let Some(placed) = placed.find(|placed| placed.id == id) {
                        let details = result.get("details").and_then(Value::as_str);
                        placed.details = details.map(str::to_owned);
                    }
                }
                (Some(_), _) => {}
            }
        }
        let is_new = self.notices.asks.len() != before;
        let mut placed = std::mem::take(&mut self.notices.placed);
        placed.retain(|placed| {
            self.notification(placed.id).is_some_and(notices::is_open)
                && placed.pane.is_none_or(|pane| self.runs(pane))
        });
        self.notices.placed = placed;
        let sent = |s: &Window, pane: Option<On<PaneId>>| -> Vec<Sent> {
            let own = s.notices.placed.iter().filter(|placed| placed.pane == pane);
            own.filter_map(|placed| s.sent(placed)).collect()
        };
        let now = tx.clock();
        let own = sent(self, None);
        self.said.get_mut().send(own, true, now);
        for at in 0..self.running.len() {
            let own = sent(self, Some(self.running[at].id));
            let (machine, program) = (self.running[at].id.machine, self.running[at].program);
            let over = match &self.running[at].what {
                What::Terminal(_) => None,
                What::Editor(editor) => {
                    let work = self.machines[machine.0].server.last();
                    let over = work.into_iter().flat_map(|work| &work.notifications);
                    let over: Vec<_> = over.filter(|one| !notices::is_open(one)).collect();
                    let said = editor.said.borrow();
                    let notes = said.notes().0.iter().filter(|note| {
                        let key = note.key(program.0);
                        over.iter().any(|one| one.key.as_ref() == Some(&key))
                    });
                    Some(notes.map(|note| note.number).collect::<Vec<_>>())
                }
            };
            let said = self.running[at].said();
            said.send(own, over.is_none(), now);
            said.over = over.unwrap_or_default();
        }
        is_new
    }

    /// The person saw these, or did the action with this number.
    fn mark(&self, machine: At, ids: &[u64], action: Option<u64>) {
        let mut args = Map::from_iter([("notifications".to_owned(), json!(ids))]);
        args.extend(action.map(|action| ("action".to_owned(), json!(action))));
        drop(self.call("notify.mark", machine, None, args));
    }

    /// Opens the panel with them. All of them count as seen, also those with a card.
    fn find_notices(&mut self) {
        let all = self
            .notices()
            .map(|(at, one)| (at.on(one), self.says_who(at, one)));
        let asks = works(&self.machines).flat_map(|(at, _, work)| {
            let asked = work.questions.iter();
            asked.map(move |asked| at.on(asked.pane))
        });
        let asks = asks.filter_map(|id| {
            let (to, pane) = sidebar::find(&self.machines, id)?;
            Some((to, agent::title(pane, self.agent(Some(id)))))
        });
        let panel = Panel::notices(all, asks, self.time);
        for at in (0..self.machines.len()).map(At) {
            let mut new: Vec<_> = self.notices().collect();
            new.retain(|(of, one)| *of == at && one.state == NotificationState::New);
            let new: Vec<_> = new.iter().map(|(_, one)| one.id).collect();
            if !new.is_empty() {
                self.mark(at, &new, None);
            }
        }
        self.composed.clear();
        self.hear(Hears::Panel(Box::new(panel)));
    }

    /// Goes to the pane of a notification, and does its action with this number, or else opens its card there. One about
    /// a task opens the page there.
    fn go_to_notice(&mut self, id: On<u64>, action: Option<u64>, tx: &mut Tx) {
        let Some(one) = self.notification(id).cloned() else {
            return self.complain("This notification is gone.", tx.clock());
        };
        if let Sender::Kea {
            task: Some(task), ..
        } = one.from
            && self.show_task(id.machine.on(task), tx)
        {
            return self.mark(id.machine, &[id.id], None);
        }
        let pane = notices::pane(id.machine, &one);
        let place = pane.and_then(|pane| Some(sidebar::find(&self.machines, pane)?.0));
        match place {
            Some(Waiting::Shown(tab, _)) => self.go(tab, pane, tx),
            // The rest waits until it is there.
            Some(Waiting::Hidden(pane)) => {
                self.bring_back(pane, tx);
                if self.order.waits() {
                    self.does(Did::Chose(Choice::Notice(id, action)), tx);
                }
                return;
            }
            None => {}
        }
        let pane = pane.filter(|_| place.is_some());
        let nth = action.and_then(|nth| Some((nth, one.actions.get(nth as usize - 1)?)));
        let Some((nth, action)) = nth else {
            return self.show_notice(id, pane, &one);
        };
        let words: Vec<_> = action.command.iter().map(OsString::from).collect();
        match self.ask_server(&words, id.machine, pane, tx) {
            Ok(Some(answer)) => {
                self.notices
                    .asks
                    .push((id, For::Does(nth, self.focus(), tx.clock()), answer))
            }
            Ok(None) => self.mark(id.machine, &[id.id], Some(nth)),
            Err(why) => self.complain(&clean(&why), tx.clock()),
        }
    }

    fn show_notice(&mut self, id: On<u64>, pane: Option<On<PaneId>>, one: &Notification) {
        if let Some((pane, note)) = self.note_of(id.machine, one) {
            let said = self.said(Some(pane)).into_iter();
            return said.for_each(|said| said.open(note.clone()));
        }
        let placed = Placed::new(id, pane);
        if let Some(sent) = self.sent(&placed)
            && let Some(said) = self.said(pane)
        {
            said.open(sent.note());
        }
        self.notices.placed.retain(|placed| placed.id != id);
        self.notices.placed.push(placed);
        self.ask_details(id);
    }

    fn ask_details(&mut self, id: On<u64>) {
        let has_details = self.notification(id).is_some_and(|one| one.has_details);
        let mut placed = self.notices.placed.iter();
        let is_missing = placed.any(|placed| placed.id == id && placed.details.is_none());
        if has_details && is_missing {
            let args = Map::from_iter([("notification".to_owned(), json!(id.id))]);
            let answer = self.call("notify.show", id.machine, None, args);
            let answer = answer.map(|answer| (id, For::Details, answer));
            self.notices.asks.extend(answer);
        }
    }

    /// The notification of the card with this number. `pane`: as for [`Window::hover_notes`].
    fn notice_of(&self, pane: Option<On<PaneId>>, number: u64) -> Option<On<u64>> {
        let mut placed = self.notices.placed.iter();
        if let Some(placed) = placed.find(|one| one.pane == pane && one.id.id == number) {
            return Some(placed.id);
        }
        let machine = pane?.machine;
        let work = self.machines[machine.0].server.last()?;
        let mut all = work.notifications.iter();
        let is_it = |one: &&Notification| {
            (self.note_of(machine, one))
                .is_some_and(|(of, note)| (Some(of), note.number) == (pane, number))
        };
        all.find(is_it).map(|one| machine.on(one.id))
    }

    /// The cross of a folded card, or a click on a small one. `pane`: as for [`Window::hover_notes`].
    pub fn close_note(&mut self, pane: Option<On<PaneId>>, number: u64) {
        if let Some(id) = self.notice_of(pane, number) {
            let args = Map::from_iter([("notification".to_owned(), json!(id.id))]);
            drop(self.call("notify.dismiss", id.machine, None, args));
        }
        self.said(pane)
            .into_iter()
            .for_each(|said| said.dismiss(number));
    }

    /// Shows all of a note in its card.
    pub fn open_note(&mut self, pane: Option<On<PaneId>>, number: u64) {
        if let Some(id) = self.notice_of(pane, number) {
            self.mark(id.machine, &[id.id], None);
            self.ask_details(id);
        }
        if let Some(said) = self.said(pane)
            && let Some(note) = said.find(number).cloned()
        {
            said.open(note);
        }
    }

    pub fn fold_note(&mut self, pane: Option<On<PaneId>>) {
        self.said(pane).into_iter().for_each(|said| {
            said.fold();
        });
    }

    /// Escape folds an open card. True: nobody else gets the key. Neovim does, because who writes there leaves Insert
    /// with it, and what they type next would be text.
    fn escapes_note(&mut self) -> bool {
        let focus = self.focus();
        let is_editor = focus
            .and_then(|pane| self.what(pane))
            .is_some_and(|what| matches!(what, What::Editor(_)));
        self.said(focus).is_some_and(Said::fold) && !is_editor
    }

    /// What the window says in the place of a tab.
    fn says(&self) -> Option<String> {
        if let Some(says) = self.order.says() {
            return Some(says.to_owned());
        }
        let work = match self.server() {
            Server::Known(work) | Server::Silent(work) => work,
            Server::Away { why, .. } | Server::Over { why, .. } => {
                return Some(format!("Not connected: {why}"));
            }
            Server::Left => return Some("This computer left your account.".to_owned()),
            Server::Connecting(_) => return self.is_slow.then(|| "Connecting…".to_owned()),
        };
        let mut hidden = work.projects.iter().flat_map(|project| &project.hidden);
        Some(match self.shown {
            Shown::With(pane) if hidden.any(|hidden| hidden.pane.id == pane.id) => format!(
                "Pane {0} is hidden. Bring it back with 'kea pane show {0}'.",
                pane.id.0
            ),
            Shown::With(pane) => format!("There is no pane {}.", pane.id.0),
            // The window has a row for it.
            _ if self.has_nothing().is_some() => return None,
            Shown::First | Shown::FirstOf(_) | Shown::Tab(_) | Shown::Page(..) => {
                match &self.shortcuts.now.ways(Action::NewTab)[..] {
                    "" => "There is no tab. Open one with 'kea tab new <project>'.".to_owned(),
                    keys => format!("There is no tab. Open one with {keys}."),
                }
            }
        })
    }

    /// The machine that shows, when it has no project yet. Enter opens a folder there.
    fn has_nothing(&self) -> Option<At> {
        let is_elsewhere = matches!(self.shown, Shown::With(_) | Shown::Page(..));
        let is_waiting = is_elsewhere || self.order.says().is_some();
        let work = self.server().now().filter(|_| !is_waiting)?;
        work.projects.is_empty().then(|| self.shown.machine())
    }

    /// As it is drawn: with the border where a person moved it. `None`: there is no tab.
    fn layout(&self) -> Option<Cow<'_, Layout>> {
        let layout = &self.tab()?.layout;
        match &self.moving {
            Moving::No => Some(Cow::Borrowed(layout)),
            Moving::Held(_, moved) | Moving::Sent(moved, _) => {
                let mut layout = layout.clone();
                moved.apply(&mut layout);
                Some(Cow::Owned(layout))
            }
        }
    }

    /// What is wrong with a file of the person.
    fn trouble(&self) -> Option<String> {
        let settings = || {
            let wrong = self.settings.trouble("settings");
            let has_more = wrong.is_some() || self.settings.now.has_machines();
            let missing = (self.others == Others::Unknown && has_more)
                .then(|| "Your other machines show when you open the window again.".to_owned());
            let says: Vec<_> = wrong.into_iter().chain(missing).collect();
            (!says.is_empty()).then(|| says.join(" "))
        };
        let colours = || self.colours.trouble("colours");
        let keys = || self.wrong_key.clone();
        (self.shortcuts.trouble("keys").or_else(keys))
            .or_else(settings)
            .or_else(colours)
            .or_else(|| self.wrong_logo.clone())
    }

    /// The person changed the settings file.
    fn take_settings(&mut self, read: Result<Settings, String>) {
        let had_sidebar = self.settings.now.sidebar.show;
        let held = self.held_setting();
        self.settings.take(read);
        if let Some((setting, new)) = held {
            let before = word(&setting.of(&self.settings.now));
            if let Some(held) = self.page.as_mut().and_then(|page| page.held.as_mut()) {
                held.before = before;
            }
            let _ = self.settings.now.change(setting, &new);
        }
        self.looks_new(had_sidebar);
    }

    /// After a change of the settings, here or in the file.
    pub fn looks_new(&mut self, had_sidebar: bool) {
        let settings = &self.settings.now;
        // Else a sidebar that the person took away would come back with another change.
        if settings.sidebar.show != had_sidebar {
            self.has_sidebar = settings.sidebar.show;
        }
        self.wear(self.theme.colours.clone());
        self.resize();
    }

    /// The window has the theme that the person looks at in the panel, or else their own. `true`: it is another one.
    fn dress(&mut self) -> bool {
        let looks_at = match &self.hears {
            Hears::Panel(panel) => panel.colours(),
            Hears::Leader(_)
            | Hears::Name(_)
            | Hears::Comment(_)
            | Hears::Field(..)
            | Hears::Filter(_)
            | Hears::NewProject(_)
            | Hears::Closing(_)
            | Hears::Gallery(_) => None,
        };
        let colours = looks_at.unwrap_or(&self.colours.now);
        let is_new = *colours != self.theme.colours;
        if is_new {
            self.wear(colours.clone());
        }
        is_new
    }

    fn wear(&mut self, colours: Colours) {
        self.theme = Theme::new(&self.settings.now, colours);
        for running in &mut self.running {
            running.renew(&self.theme);
        }
        if let Some(page) = &mut self.page {
            page.renew(&self.theme);
        }
    }

    /// Whether the card of the page has a cursor that a person sees blink.
    fn page_blinks(&self) -> bool {
        let area = self.area().map(|(area, _)| area.w);
        matches!(self.shown, Shown::Page(Which::Settings, _))
            && self.is_in_front
            && matches!(self.hears, Hears::Leader(Leader::Off | Leader::Ended))
            && area.is_some_and(|width| page::widths(width).1.is_some())
    }

    /// Goes to the page, from the tab that shows now.
    pub fn show_page(&mut self, page: Which, now: f64) {
        let before = match self.shown {
            Shown::Page(shown, _) if shown == page => return,
            Shown::Page(_, before) => before,
            _ => Before {
                machine: self.shown.machine(),
                tab: self.at().map(|tab| tab.id),
            },
        };
        self.stop();
        // A key that is still held is not for the page. A name that one types is whole.
        self.hear(Hears::Leader(Leader::Ended));
        self.show(Shown::Page(page, before), now);
        self.keep_empty(now);
    }

    /// The cross of the shown page, and Escape in it.
    pub fn close_page(&mut self, tx: &mut Tx) {
        let Shown::Page(page, _) = self.shown else {
            return;
        };
        self.leave_page(tx);
        match page {
            Which::Settings => self.page = None,
            Which::Tasks => self.tasks = None,
            // Its view goes on as it is.
            Which::Plugin(_) => {}
        }
    }

    pub fn shown_page(&self) -> Option<Which> {
        match self.shown {
            Shown::Page(page, _) => Some(page),
            _ => None,
        }
    }

    /// By its name in the command. `None`: back from the one that shows.
    fn go_to_page(&mut self, name: Option<&str>, account: Option<&str>, tx: &mut Tx) {
        match name {
            None => self.close_page(tx),
            Some("board") => self.open_tasks(tx),
            Some("settings") => self.open_page(tx),
            Some(plugin) => {
                let before = self.focused_view();
                self.open_plugin_page(plugin, tx);
                if let Some(account) = account {
                    self.switch_to(account, tx);
                }
                if self.focused_view() != before {
                    self.take_views(tx.clock(), tx);
                    self.surprise();
                }
            }
        }
    }

    /// Goes back to the tab from before the page, or to the first one of its machine.
    pub fn leave_page(&mut self, tx: &mut Tx) {
        let Shown::Page(_, before) = self.shown else {
            return;
        };
        let now = tx.clock();
        let first = Shown::FirstOf(before.machine);
        let shown = before.tab().map_or(first, Shown::Tab);
        // The tab can be gone since then.
        self.show(shown.next(None, &self.machines), now);
        // Nor is the one that closed it for the program.
        self.hear(Hears::Leader(Leader::Ended));
        self.keep_empty(now);
        self.went(now);
    }

    /// Opens the panel with the themes. One that is wrong is not among them.
    pub fn find_theme(&mut self, tx: &mut Tx) {
        let folder = self.changes.profile.themes().unwrap_or_default();
        let colours = |name: String| Some((theme::read(&folder, &name).colours.ok()?, name));
        let all = theme::names(&folder).into_iter().filter_map(colours);
        let all = all.map(|(colours, name)| (name, colours)).collect();
        self.composed.clear();
        let panel = Panel::themes(all, &self.settings.now.theme);
        self.hears = Hears::Panel(Box::new(panel));
        self.panel().inspect(|panel| panel.reveal(tx));
    }

    /// Opens the panel with the fonts, for this setting.
    pub fn find_font(&mut self, setting: &'static Setting, tx: &mut Tx) {
        self.composed.clear();
        let now = word(&setting.of(&self.settings.now));
        self.hears = Hears::Panel(Box::new(Panel::fonts(setting, &now)));
        self.panel().inspect(|panel| panel.reveal(tx));
    }

    /// What was read before this has the old value, and the file is read again now.
    pub fn write_setting(&self, setting: &Setting, new: &str) -> Result<(), String> {
        // No test writes into the home of the one who runs it.
        if !cfg!(test) {
            Settings::set(&self.changes.profile, setting, new)?;
        }
        while self.changes.settings.try_recv().is_ok() {}
        Ok(())
    }

    /// The person chose this theme. The other windows read it from the file.
    pub fn set_theme(&mut self, name: String, colours: Colours) {
        let setting = Setting::named("theme").expect("it is in the list of the settings");
        let wrote = self.write_setting(setting, &name);
        if let Err(why) = &wrote {
            self.fail_setting(why.clone());
        }
        self.colours.take(wrote.map(|()| {
            self.settings.now.theme = name;
            colours
        }));
        self.resize();
    }

    /// The person changed the keys file.
    fn take_keys(&mut self, read: Read) {
        self.shortcuts.take(read);
        self.check_keys();
        match &mut self.hears {
            Hears::Panel(panel) => panel.has_keys(&self.shortcuts.now),
            // The keys so far can mean something else now.
            Hears::Leader(leader @ Leader::Waits(_)) => *leader = Leader::Waits(Vec::new()),
            Hears::Leader(Leader::Off | Leader::Ended)
            | Hears::Name(_)
            | Hears::Comment(_)
            | Hears::Field(..)
            | Hears::Filter(_)
            | Hears::NewProject(_)
            | Hears::Closing(_)
            | Hears::Gallery(_) => {}
        }
    }

    /// Whether the server of this machine has the commands in the keys file. Without one, it is looked at later.
    fn check_keys(&mut self) {
        let commands = self.machines[HERE.0].link.commands.borrow().clone();
        self.wrong_key = commands.and_then(|all| self.shortcuts.now.check(&all));
    }

    /// The window has each computer of the account that was ever connected with this one, and no other. One that is in
    /// the settings too is there once, as the settings say.
    fn meet_computers(&mut self, now: f64) {
        let Some(work) = self.machines[HERE.0].server.now().cloned() else {
            return;
        };
        for at in (1..self.machines.len()).map(At) {
            let Whence::Account(id) = &self.machines[at.0].whence else {
                continue;
            };
            let is_known = work.computers.iter().any(|one| one.machine == *id);
            let is_twice =
                |one: &Machine| one.whence == Whence::Settings && one.id().as_ref() == Some(id);
            let stays = is_known && !self.machines.iter().any(is_twice);
            if !stays && self.machines[at.0].server != Server::Left {
                self.machines[at.0].link.close();
                self.follow(at, Server::Left, now);
            }
        }
        for computer in work.computers.iter().filter(|one| one.seen.is_some()) {
            let old = self.machines.iter().position(|one| one.is(computer));
            if old.is_some_and(|at| self.machines[at].server != Server::Left) {
                continue;
            }
            let Changes {
                profile,
                wake,
                look,
                ..
            } = &self.changes;
            match machine::of_account(profile, computer, &look.subscribe(), wake) {
                // An `At` is a place in this list, so none ever moves.
                Ok(new) => match old {
                    Some(at) => self.machines[at] = new,
                    None => self.machines.push(new),
                },
                Err(why) => self.complain(&why, now),
            }
        }
        for computer in &work.computers {
            let Some(machine) = self.machines.iter_mut().find(|one| one.is(computer)) else {
                continue;
            };
            // It can be there again, and the pause between two tries is long by then.
            let is_news = machine.seen != computer.seen;
            machine.seen = computer.seen;
            if is_news && matches!(machine.server, Server::Away { .. }) {
                machine.link.want(Want::Connect);
            }
        }
        // Without the settings, nobody knows which other ones there are.
        if self.others == Others::Open {
            let settings = self
                .machines
                .iter()
                .filter(|one| one.whence == Whence::Settings);
            let own = settings.filter_map(Machine::id);
            let all: Vec<_> = work
                .computers
                .iter()
                .map(|one| one.machine.clone())
                .chain(own)
                .collect();
            if self.kept_of != all {
                machine::keep_only(&self.changes.profile, &all);
                self.kept_of = all;
            }
        }
    }

    /// Takes what the server of this machine says.
    fn follow(&mut self, at: At, server: Server, now: f64) {
        let focus = self.focus();
        let mut order = self.project_places();
        let before = std::mem::replace(&mut self.machines[at.0].server, server);
        self.shut_bottom();
        // One that comes or goes changes no order.
        let mut after = self.project_places();
        after.retain(|(_, key)| order.iter().any(|(_, one)| one == key));
        order.retain(|(_, key)| after.iter().any(|(_, one)| one == key));
        self.glides |= order != after;
        if let Some(work) = self.machines[at.0].server.now() {
            let tabs: Vec<_> = tabs(work).map(|tab| at.on(tab.id)).collect();
            self.zooms
                .retain(|tab, _| tab.machine != at || tabs.contains(tab));
        }
        // The person typed a command that asks something. Who types already goes on.
        if let (Some(before), Some(work)) = (before.now(), self.machines[at.0].server.now()) {
            let mut asked = work.questions.iter().filter(|asked| asked.typed);
            let new = asked.find(|asked| !before.questions.contains(asked));
            let is_own = self.sends.is_some();
            let new = new.filter(|asked| is_own || self.half_line != Some(at.on(asked.pane)));
            let new = new.filter(|_| self.composed.is_empty());
            self.opens = new.map(|asked| at.on(*asked)).or(self.opens);
        }
        // What came while nobody looked has only the bell, but not what came since the last word of this server.
        if let (Some(before), Some(work)) = (before.last(), self.machines[at.0].server.now()) {
            for one in notices::new(&before.notifications, &work.notifications) {
                let pane = notices::pane(at, one).filter(|pane| {
                    let is_it = |running: &&Running| running.id == *pane;
                    let running = self.running.iter().find(is_it);
                    running.is_some_and(|running| matches!(running.what, What::Terminal(_)))
                });
                let id = at.on(one.id);
                self.notices.placed.retain(|placed| placed.id != id);
                self.notices.placed.push(Placed::new(id, pane));
            }
        }
        let half_line = self
            .half_line
            .and_then(|pane| Some((pane, self.program_in(pane)?)));
        let before = before.last().filter(|_| self.shown.machine() == at);
        let begins = matches!(self.shown, Shown::First | Shown::With(_));
        let shown = self
            .shown
            .next(before.map(|before| &**before), &self.machines);
        // Another machine changes nothing in the shown tab.
        if self.shown != shown || shown.machine() == at {
            self.show(shown, now);
        }
        // Unfinished text of an input method does not move to another pane.
        if self.focus() != focus {
            self.composed.clear();
            if let Some(running) = self.focused() {
                running.touch(now);
            }
        }
        // Another program has the pane, and the rest of a line for the one before is not for it: a shell would run it.
        if let Some((pane, program)) = half_line
            && self.focus() == Some(pane)
            && self.program_in(pane).is_some_and(|now| now != program)
        {
            self.half_line = None;
            let does = Does::Taken { since: now };
            self.empty = Some(Empty { pane, does });
        }
        self.keep_zoom();
        self.keep_empty(now);
        // The person opened the window on this tab.
        if begins && matches!(self.shown, Shown::Tab(_)) {
            self.went(now);
        }
    }

    /// Of a pane of the shown tab.
    fn program_in(&self, pane: On<PaneId>) -> Option<ProgramId> {
        let running = self.running.iter().find(|running| running.id == pane);
        running.map(|running| running.program)
    }

    /// After a change of the focus or of what is in the pane that has it.
    fn keep_empty(&mut self, now: f64) {
        let Some(pane) = self.focus() else {
            self.empty = None;
            return;
        };
        let does = (self.empty.take()).and_then(|empty| (empty.pane == pane).then_some(empty.does));
        let does = match (does, self.has_in(pane)) {
            (Some(does @ Does::Starts { .. }), _) => does,
            (Some(Does::Taken { .. }) | None, In::Nothing) => Does::Unasked,
            (Some(does @ Does::Taken { .. }), In::Starting | In::Program) => does,
            // One that starts can still go again, and the refusal can come before that.
            (Some(does), In::Nothing | In::Starting) => does,
            (Some(_), In::Program) => Does::Taken { since: now },
            (None, In::Starting | In::Program) => return,
        };
        self.empty = Some(Empty { pane, does });
    }

    /// The person went to the pane that has the keys now.
    fn went(&mut self, now: f64) {
        // Another one at the bottom is one row again.
        let block = self.block_in_front();
        let block = block.filter(|block| block.stands == Standing::Bottom);
        self.bottom.open = block.map(|block| block.head());
        if let Some(empty) = &mut self.empty {
            empty.does.went(now);
        }
    }

    /// This pane, when the shown tab has it.
    pub fn shown_pane(&self, pane: On<PaneId>) -> Option<&kea_client::Pane> {
        let panes = place(&self.tab()?.layout, Rect::default()).panes;
        let mut panes = panes.into_iter().map(|(pane, _)| pane);
        panes.find(|there| self.on(there) == pane)
    }

    /// What the server says of this pane of the shown tab.
    fn has_in(&self, pane: On<PaneId>) -> In {
        match self.shown_pane(pane) {
            Some(pane) => match &pane.content {
                Content::Empty => In::Nothing,
                Content::Terminal(terminal) if terminal.state == Life::Starting => In::Starting,
                Content::Terminal(_)
                | Content::Editor(_)
                | Content::View(_)
                | Content::Unknown(_) => In::Program,
            },
            None => In::Program,
        }
    }

    /// Whether the pane that has the keys shows its list, and a key can choose.
    pub fn asks(&self) -> bool {
        self.empty.as_ref().is_some_and(|empty| match empty.does {
            Does::Unasked | Does::Asks(_) | Does::Typed { .. } => true,
            Does::Starts { .. } | Does::Taken { .. } => false,
        })
    }

    /// Whether this window starts a program in this pane and waits for it.
    fn starts_in(&self, pane: On<PaneId>) -> bool {
        let empty = self.empty.as_ref().filter(|empty| empty.pane == pane);
        empty.is_some_and(|empty| matches!(empty.does, Does::Starts { .. }))
    }

    /// Somebody clicked a line of the list in this pane.
    pub fn pick_in(&mut self, pane: On<PaneId>, key: char, tx: &mut Tx) {
        if let Some(tab) = self.at() {
            self.click(tab, Some(pane), tx);
            self.does(Did::Chose(Choice::Open(pane, key)), tx);
        }
    }

    /// Starts the entry with this letter in the empty pane, if that has the keys.
    fn open(&mut self, pane: On<PaneId>, key: char, tx: &mut Tx) {
        let mut entries = self.shortcuts.now.opens.iter();
        let Some(entry) = entries.find(|entry| entry.key == key) else {
            return;
        };
        if !self.asks() || self.focus() != Some(pane) {
            return;
        }
        // The pane is still empty, so the file comes into it, and Escape goes back to the list.
        if entry.runs == Runs::File {
            return self.search(PickSource::Files, tx);
        }
        let mut args = about(pane.id);
        if let Some(program) = entry.program() {
            args.insert("program".to_owned(), json!(program));
            if self.fills_ended(pane.machine) {
                args.insert("shell_after".to_owned(), json!(true));
            }
        }
        let not_connected = format!("{} did not start: Not connected.", entry.name);
        self.swallow();
        let is_connected = self.machines[pane.machine.0].server.now().is_some();
        let answer = is_connected.then(|| self.call("pane.start", pane.machine, None, args));
        let Some(answer) = answer.flatten() else {
            return self.complain(&not_connected, tx.clock());
        };
        let does = Does::Starts { key };
        self.empty = Some(Empty { pane, does });
        self.wait(To::Start(pane.id), pane.machine, Some(answer), tx);
    }

    /// Whether this command of the machine has the argument: an older server refuses it. `true` too while it did not say
    /// its commands yet.
    pub fn takes(&self, machine: At, command: &str, argument: &str) -> bool {
        let commands = self.machines[machine.0].link.commands.borrow();
        let Some(all) = commands.as_ref() else {
            return true;
        };
        let mut own = all.iter().filter(|one| one.name == command);
        own.any(|one| one.args.iter().any(|field| field.name == argument))
    }

    pub fn shown_machine(&self) -> At {
        self.shown.machine()
    }

    /// Whether the server of this machine can start a program where another one ended. An older one refuses the
    /// arguments for it.
    fn fills_ended(&self, machine: At) -> bool {
        self.starts_with(machine, "shell_after")
    }

    /// Whether `pane.start` of this machine knows this argument.
    fn starts_with(&self, machine: At, arg: &str) -> bool {
        let commands = self.machines[machine.0].link.commands.borrow();
        let start = commands.iter().flat_map(|all| all.iter());
        let mut start = start.filter(|command| command.name == "pane.start");
        start.any(|command| command.args.iter().any(|field| field.name == arg))
    }

    /// What is with this pane, when its program ended and another one can have its place.
    fn over(&self, pane: &kea_client::Pane) -> Option<Over> {
        let id = self.on(pane);
        let Content::Terminal(terminal) = &pane.content else {
            return None;
        };
        let running = self.running.iter().find(|running| running.id == id)?;
        let mut enter = Enter::Shell;
        let how = match (terminal.state, terminal.after) {
            (Life::Ended(_), After::Shell) => return Some(Over::Goes),
            (Life::Ended(Exit::Code(code)), After::Nothing) => format!("Ended with code {code}."),
            (Life::Ended(Exit::Signal(signal)), After::Nothing) => {
                format!("Ended by signal {signal}.")
            }
            (Life::Ended(Exit::Unknown), After::Nothing) => "Ended, and nobody saw how.".to_owned(),
            (Life::Lost, _) if self.starts_with(id.machine, "again") => {
                match running.contact() {
                    Contact::Gone(Some(_)) => {
                        enter = Enter::Again;
                        "Lost in a restart.".to_owned()
                    }
                    Contact::Gone(None) => "Lost in a restart.".to_owned(),
                    // Such as an older server. Nothing starts that the person did not see.
                    _ => "Lost in a restart. Kea cannot show the command.".to_owned(),
                }
            }
            (Life::Lost, _) => "Lost: what held this program is gone.".to_owned(),
            _ => return None,
        };
        let is_there = self.machines[id.machine.0].server.now().is_some();
        let is_over = matches!(running.contact(), Contact::Over(_) | Contact::Gone(_));
        (is_over && is_there && self.fills_ended(id.machine)).then_some(Over::Waits(how, enter))
    }

    /// What this key starts in the pane that has the keys, because its program ended.
    fn starts_after(&mut self, did: &Did, now: f64) -> Option<(On<PaneId>, Enter)> {
        let pane = self.focus()?;
        let Some(Over::Waits(_, enter)) = self.over(self.shown_pane(pane)?) else {
            return None;
        };
        self.focused()?
            .starts_shell(did, now)
            .then_some((pane, enter))
    }

    /// The program did not start, or nobody knows. What was typed for it reaches nothing. `is_taken`: somebody
    /// else was first.
    pub fn did_not_start(
        &mut self,
        pane: On<PaneId>,
        is_taken: bool,
        why: String,
        kept: Vec<Did>,
        tx: &mut Tx,
    ) {
        let now = tx.clock();
        self.empty = None;
        let is_program = match self.has_in(pane) {
            In::Nothing => false,
            In::Starting => is_taken,
            In::Program => true,
        };
        if is_program {
            let does = Does::Taken { since: now };
            self.empty = Some(Empty { pane, does });
            let why = match kept.is_empty() {
                true => why,
                false => format!("{why} {INPUT_DROPPED}"),
            };
            return self.complain(&why, now);
        }
        let mut does = Does::Unasked;
        does.told(why, now);
        // The text stands there as one that chose nothing, so that its rest does not choose either. What the
        // person chose after it is meant in any case, such as a close, and what follows is for that.
        let is_text = |did: &Did| !matches!(did, Did::Chose(_));
        let texts = kept.iter().take_while(|did| is_text(did)).count();
        let mut kept = kept.into_iter();
        for did in kept.by_ref().take(texts) {
            does.hears(&did, &[], now);
        }
        self.empty = Some(Empty { pane, does });
        self.does_all(kept, tx);
    }

    /// The key that was just pressed can still be held, and its repeats are for nobody.
    fn swallow(&mut self) {
        if let Hears::Leader(leader @ Leader::Off) = &mut self.hears {
            *leader = Leader::Ended;
        }
    }

    /// Files of this machine, on a terminal. It gets the keys, as with a click.
    fn drop_files(&mut self, pane: On<PaneId>, files: &[PathBuf], tx: &mut Tx) {
        if let Some(tab) = self.at() {
            self.click(tab, Some(pane), tx);
        }
        self.give_files(pane, files, tx.clock());
    }

    /// The terminal gets the paths of these files of this machine, also when it is on another one.
    fn give_files(&mut self, pane: On<PaneId>, files: &[PathBuf], now: f64) {
        if pane.machine != HERE {
            // The paths mean nothing there, or another file.
            let says = match files {
                [one] => one.file_name().unwrap_or_default().display().to_string(),
                all => format!("{} files", all.len()),
            };
            return self.copy_to(pane, dropped::What::Files(files.to_vec()), &says, now);
        }
        let files = files
            .iter()
            .map(|file| Text::from(file.clone().into_os_string()));
        let mut args = about(pane.id);
        args.insert("files".to_owned(), files.map(|file| json!(file)).collect());
        self.call("pane.drop", pane.machine, Some(pane), args);
    }

    /// An image of the clipboard, which has no text. Its server makes a file of it and pastes the path, as for dropped
    /// files. `pane`: the one with the keys at the press. `None`: another one was to get them, and nobody knew which.
    fn paste_image(&mut self, pane: Option<On<PaneId>>, bytes: Vec<u8>, now: f64) {
        let Some(pane) = pane else {
            return self.complain(INPUT_DROPPED, now);
        };
        if !matches!(self.what(pane), Some(What::Terminal(_))) {
            return self.complain("An image can only be pasted into a terminal.", now);
        }
        let name = format!("screenshot-{}.png", crate::footer::time());
        self.copy_to(pane, dropped::What::Image { name, bytes }, "the image", now);
    }

    /// The server of the pane pastes the paths that the files have there, when all of them came. `says`: what they are,
    /// for the person.
    fn copy_to(&mut self, pane: On<PaneId>, what: dropped::What, says: &str, now: f64) {
        let machine = &self.machines[pane.machine.0];
        let Some(running) = self.running.iter().find(|running| running.id == pane) else {
            return;
        };
        let (tell, percent) = watch::channel(0);
        let copies = Copies {
            pane: pane.id,
            program: running.program,
            what,
            there: machine.name.clone(),
            percent: tell,
            failed: running.trouble(),
        };
        if machine.link.want(Want::Copy(copies)) {
            self.copying.push(Copying {
                pane,
                says: format!("Copying {} to {}…", clean(says), machine.name),
                since: now,
                is_slow: false,
                percent,
            });
        }
    }

    /// Gets a file of this machine for a link. See [`Window::take_fetched`].
    pub fn fetch(&mut self, machine: At, file: PathBuf, gets: Gets, now: f64) {
        let ((percent, how_much), (done, came)) = (watch::channel(0), oneshot::channel());
        let wanted = Fetch {
            file: file.clone(),
            gets,
            percent,
            done,
        };
        let there = &self.machines[machine.0];
        if !there.link.want(Want::Fetch(wanted)) {
            return;
        }
        if let Some(pane) = self.focus().filter(|_| machine != HERE) {
            let name = file.file_name().unwrap_or_default().display().to_string();
            self.copying.push(Copying {
                pane,
                says: format!("Copying {} from {}…", plain(&name), there.name),
                since: now,
                is_slow: false,
                percent: how_much,
            });
        }
        self.fetching.push(Fetching {
            machine,
            file,
            done: came,
        });
    }

    /// Those that are here, or why they are not. One whose connection ended says nothing: each pane says that.
    pub fn take_fetched(&mut self) -> Vec<(At, PathBuf, Result<Got, String>)> {
        let mut came = Vec::new();
        self.fetching.retain_mut(|one| match one.done.try_recv() {
            Ok(got) => {
                came.push((one.machine, one.file.clone(), got));
                false
            }
            Err(oneshot::error::TryRecvError::Empty) => true,
            Err(oneshot::error::TryRecvError::Closed) => false,
        });
        came
    }

    /// True: a pane says something else about the files on their way.
    fn look_at_copies(&mut self, now: f64) -> bool {
        let mut is_new = false;
        self.copying.retain_mut(|one| {
            let has_changed = one.percent.has_changed();
            one.percent.mark_unchanged();
            let was_slow = std::mem::replace(&mut one.is_slow, now >= one.since + SLOW);
            is_new |= was_slow != one.is_slow || !matches!(has_changed, Ok(false));
            // The sender goes at the end.
            has_changed.is_ok()
        });
        is_new
    }

    /// Somebody clicked this tab, or a pane in it.
    pub fn click(&mut self, tab: On<TabId>, pane: Option<On<PaneId>>, tx: &mut Tx) {
        self.hear(Hears::Leader(Leader::Off));
        let focus = self.focus();
        if self.at() == Some(tab)
            && (pane.is_none() || pane == focus)
            && focus.is_some_and(|focus| self.starts_in(focus))
        {
            // It has the keys already.
            return;
        }
        if self.order.click(tab.machine) {
            self.complain(INPUT_DROPPED, tx.clock());
        }
        // Nobody listens any more for the end of the start.
        if !self.order.waits() && focus.is_some_and(|focus| self.starts_in(focus)) {
            self.empty = None;
        }
        self.does(Did::Chose(Choice::Show(tab, pane)), tx);
    }

    /// All that a person types or chooses comes here. It happens now, or in its order when the keys
    /// wait for another pane.
    pub fn does(&mut self, did: Did, tx: &mut Tx) {
        // The panel is of the window, and the next keys are for its field.
        if let Did::Chose(Choice::Act(
            action @ (Action::Find
            | Action::Files
            | Action::Text
            | Action::Pick(_)
            | Action::List
            | Action::Hidden
            | Action::Archived
            | Action::Notices
            | Action::Theme
            | Action::OpenFolder
            | Action::NewProject),
        )) = did
        {
            return self.act(action, tx);
        }
        if let Did::Chose(Choice::Folders(machine)) = did {
            return self.open_folder(machine, tx);
        }
        if let Did::Chose(Choice::NewProject(machine)) = did {
            return self.new_project(machine, tx);
        }
        if let Did::Chose(Choice::Connect(machine)) = did {
            // Without a thread, no try can help, and the row says why.
            let _ = self.machines[machine.0].link.want(Want::Connect);
            return;
        }
        // What is typed while the box is open is for nobody else.
        if matches!(
            self.hears,
            Hears::NewProject(_) | Hears::Closing(_) | Hears::Gallery(_)
        ) && !matches!(did, Did::Chose(_))
        {
            return;
        }
        let did = match did {
            Did::Chose(Choice::Theme(name, colours)) => return self.set_theme(name, *colours),
            Did::Chose(Choice::Font(name, font)) => {
                if let Some(setting) = Setting::named(name) {
                    self.set_setting(setting, &font);
                }
                return;
            }
            did => did,
        };
        let is_early = self.order.awaits_empty();
        let did = match self.order.take(did) {
            Taken::Now(did) => did,
            Taken::Kept => {
                if is_early {
                    self.swallow();
                }
                return;
            }
            Taken::Dropped => return self.complain(INPUT_DROPPED, tx.clock()),
        };
        let now = tx.clock();
        if let Some(Empty { pane, does }) = &mut self.empty
            && !matches!(did, Did::Chose(_))
        {
            let pane = *pane;
            match does {
                Does::Taken { since } if now < *since + choice::UNREAD => {
                    *since = now;
                    return self.complain(INPUT_DROPPED, now);
                }
                Does::Taken { .. } => self.empty = None,
                _ => {
                    if let Some(key) = does.hears(&did, &self.shortcuts.now.opens, now) {
                        self.open(pane, key, tx);
                    }
                    return;
                }
            }
        }
        if let Shown::Page(page, _) = self.shown
            && !matches!(did, Did::Chose(_))
        {
            let key = match &did {
                Did::Key(key) => Some(key),
                Did::Text(_) | Did::Paste(_) | Did::Chose(_) => None,
            };
            let keys = &self.shortcuts.now;
            return match page {
                Which::Settings => {
                    let does = key.and_then(|key| keys.in_list(key));
                    self.page_hears(&did, does, tx)
                }
                Which::Tasks => {
                    let does = key.and_then(|key| keys.in_card(key));
                    self.tasks_hear(&did, does, tx)
                }
                Which::Plugin(page) => self.plugin_page_hears(page, &did, tx),
            };
        }
        if let (Did::Key(kea_term::Key::ENTER), Some(machine)) = (&did, self.has_nothing()) {
            return self.new_project(machine, tx);
        }
        match did {
            Did::Text(_) | Did::Paste(_) | Did::Key(_) => match self.starts_after(&did, now) {
                Some((pane, enter)) => {
                    self.swallow();
                    let mut args = about(pane.id);
                    if enter == Enter::Again {
                        args.insert("again".to_owned(), json!(true));
                    }
                    let answer = self.call("pane.start", pane.machine, Some(pane), args);
                    self.wait(To::Start(pane.id), pane.machine, answer, tx);
                }
                None => self.send(did, tx),
            },
            Did::Chose(choice) => match choice {
                Choice::Show(tab, pane) => self.go(tab, pane, tx),
                Choice::BringBack(pane) => self.bring_back(pane, tx),
                Choice::Unarchive(project) => {
                    let args = Map::from_iter([("project".to_owned(), json!(project.id))]);
                    let focus = self.focus();
                    let answer = self.call("project.unarchive", project.machine, focus, args);
                    self.wait(To::NewTab, project.machine, answer, tx);
                }
                Choice::Close(pane) => self.close(pane, tx),
                Choice::CloseForGood(what) => self.close_for_good(what, tx),
                Choice::Open(pane, key) => self.open(pane, key, tx),
                Choice::Edit(edit) => self.edit(edit, tx),
                Choice::Task(id) => self.read_task(id, tx),
                Choice::Folders(machine) => self.open_folder(machine, tx),
                Choice::NewProject(machine) => self.new_project(machine, tx),
                Choice::NewTab(project) => self.new_tab(project, tx),
                // It changes only the panel.
                Choice::Into(_) => {}
                // They wait for nothing, so they are done above.
                Choice::Theme(..) | Choice::Font(..) | Choice::Answer(..) | Choice::Connect(_) => {}
                Choice::Project(machine, folder) => self.chose_folder(machine, folder, tx),
                Choice::Notice(id, action) => self.go_to_notice(id, action, tx),
                Choice::Act(action) => self.act(action, tx),
                Choice::Call(call) => self.calls(call, tx),
            },
        }
    }

    /// What was kept, in its order. What one typed after a click is for that place only: when it went
    /// meanwhile, the rest is dropped.
    fn does_all(&mut self, kept: impl IntoIterator<Item = Did>, tx: &mut Tx) {
        for did in kept {
            let to = match did {
                Did::Chose(Choice::Show(tab, pane)) => Some((tab, pane)),
                _ => None,
            };
            self.does(did, tx);
            // Kept once more, it is looked at when it happens.
            if let Some((tab, pane)) = to
                && !self.order.waits()
                && (self.at() != Some(tab) || pane.is_some_and(|pane| self.focus() != Some(pane)))
            {
                return self.complain(INPUT_DROPPED, tx.clock());
            }
        }
    }

    /// The keys wait no longer: they go to where `end` says, and what was kept goes there too. With an
    /// action in it that makes them wait again, the rest waits for that one.
    pub fn arrive(&mut self, end: End, kept: Vec<Did>, tx: &mut Tx) {
        let now = tx.clock();
        if self.folders().is_some_and(Folders::opens) {
            let why = match &end {
                End::Goes(..) => None,
                End::Refused(refused) => {
                    let machine = self
                        .folders()
                        .and_then(|folders| folders.elsewhere.as_deref());
                    Some(folders::why(refused, machine))
                }
                End::Late => Some("No answer. The project can still come.".to_owned()),
                End::Lost => Some("The connection ended. The project can still come.".to_owned()),
            };
            match why {
                Some(why) => return self.fail_folders(why),
                None => self.close_panel(),
            }
        }
        let starts = self.empty.as_ref().and_then(|empty| match empty.does {
            Does::Starts { key } => Some((empty.pane, key)),
            _ => None,
        });
        if let Some((pane, key)) = starts {
            let mut entries = self.shortcuts.now.opens.iter();
            let entry = entries.find(|entry| entry.key == key);
            let elsewhere = (pane.machine != HERE).then(|| &self.machines[pane.machine.0].name[..]);
            let is_taken =
                matches!(&end, End::Refused(refused) if refused.reason == Reason::NotEmpty);
            let why = match (&end, entry) {
                (End::Goes(..), _) => None,
                (End::Refused(_), _) if is_taken => {
                    Some("Something else was started here first.".to_owned())
                }
                // The words of the server do not say which one.
                (End::Refused(refused), Some(entry)) => {
                    Some(choice::why(entry, refused, elsewhere))
                }
                (End::Refused(refused), None) => Some(clean(&refused.why)),
                (End::Late, _) => Some("No answer. The program can still start here.".to_owned()),
                (End::Lost, _) => {
                    Some("The connection ended. The program can still start here.".to_owned())
                }
            };
            if let Some(why) = why {
                return self.did_not_start(pane, is_taken, why, kept, tx);
            }
            self.empty = None;
        }
        // This window put it there, so what one typed since then is meant for it.
        if let (End::Goes(.., Some(pane)), Some(empty)) = (&end, &self.empty)
            && empty.pane == *pane
            && matches!(empty.does, Does::Taken { .. })
        {
            self.empty = None;
        }
        let is_there = match end {
            End::Refused(refused) => {
                // A terminal says it already.
                if self.empty.is_some() || !kept.is_empty() || self.focused().is_none() {
                    self.complain(&clean(&refused.why), now);
                }
                return;
            }
            // Another pane never gets what was meant for this one.
            End::Goes(machine, tab, pane) => {
                // Without both, the keys came to the next pane by themselves.
                if let Some(at) = tab.or(self.at())
                    && (tab.is_some() || pane.is_some())
                {
                    self.go(at, pane, tx);
                }
                self.shown.machine() == machine
                    && tab.is_none_or(|id| self.at() == Some(id))
                    && pane.is_none_or(|id| self.focus() == Some(id))
            }
            End::Late if kept.is_empty() => {
                return self.complain("No answer. It can still happen.", now);
            }
            End::Late | End::Lost => false,
        };
        if is_there {
            self.does_all(kept, tx);
        } else if !kept.is_empty() {
            self.complain(INPUT_DROPPED, now);
        }
    }

    /// Says in the active pane what went wrong, or in the corner of the window when none can.
    pub fn complain(&mut self, why: &str, now: f64) {
        if self.asks()
            && let Some(empty) = &mut self.empty
        {
            empty.does.told(why.to_owned(), now);
        } else if let Some(terminal) = self.focused() {
            terminal.trouble()(why.to_owned());
        } else {
            self.said.get_mut().tell(why, now);
        }
    }

    fn show(&mut self, shown: Shown, now: f64) {
        if self.shown != shown {
            self.save_setting();
            // All of this belongs to the tab before.
            self.composed.clear();
            self.moving = Moving::No;
            self.accounts_at = None;
            self.shown = shown;
        }
        let Some(layout) = self.tab().map(|tab| tab.layout.clone()) else {
            self.running.clear();
            return;
        };
        let places = place(&layout, Rect::default());
        let machine = self.shown.machine();
        // The other one can have a pane with the same number.
        let programs = places
            .panes
            .iter()
            .filter_map(|(pane, _)| match &pane.content {
                Content::Terminal(terminal) => Some((machine.on(pane.id), terminal.program, false)),
                Content::Editor(editor) => Some((machine.on(pane.id), editor.program, true)),
                Content::Empty | Content::View(_) | Content::Unknown(_) => None,
            });
        let programs: Vec<_> = programs.collect();
        self.running.retain(|t| {
            programs
                .iter()
                .any(|(id, program, _)| (t.id, t.program) == (*id, *program))
        });
        for (pane, program, is_editor) in programs {
            if self.running.iter().any(|t| t.id == pane) {
                continue;
            }
            let link = &self.machines[machine.0].link;
            if is_editor {
                let (half, reader) = stream::halves();
                if !link.want(Want::Edit(pane.id, Box::new(reader))) {
                    half.shown().contact = Contact::Over("Not connected.".to_owned());
                }
                let editor = What::Editor(Box::new(Editor::new(half)));
                self.running.push(Running::new(pane, program, editor, now));
                continue;
            }
            // Without memory for it, the pane stays empty.
            if let Ok((half, reader)) = Pane::new(self.theme.terminal()) {
                if !link.want(Want::Show(pane.id, Box::new(reader))) {
                    half.shown().contact = Contact::Over("Not connected.".to_owned());
                }
                let terminal = What::Terminal(Box::new(Terminal::new(half)));
                self.running
                    .push(Running::new(pane, program, terminal, now));
            }
        }
        self.resize();
    }

    /// Goes back to what the server says, where its answer is there.
    fn settle(&mut self) -> bool {
        let mut is_new = false;
        if let Clicked::Sent(_, answer) = &mut self.clicked
            && answer.is_in()
        {
            self.clicked = Clicked::No;
            is_new = true;
        }
        if let Moving::Sent(_, answer) = &mut self.moving
            && answer.is_in()
        {
            self.moving = Moving::No;
            self.resize();
            is_new = true;
        }
        is_new | self.is_named()
    }

    /// The pane that gets the keys.
    pub fn focus(&self) -> Option<On<PaneId>> {
        let Tab { layout, focus, .. } = self.tab()?;
        let machine = self.shown.machine();
        // A pane of another machine can have the same number.
        let clicked = match self.clicked {
            Clicked::Sent(pane, _) if pane.machine == machine => Some(pane.id),
            Clicked::Sent(..) | Clicked::No => None,
        };
        let focus = clicked.filter(|pane| has(layout, *pane)).or(*focus);
        let focus = focus.unwrap_or_else(|| layout::first(layout));
        Some(machine.on(focus))
    }

    /// Gives the keys to a pane of the tab.
    fn choose(&mut self, pane: On<PaneId>) {
        if self.focus() == Some(pane) {
            return;
        }
        // These belong to the pane before.
        self.composed.clear();
        self.stop();
        if let Some(answer) = self.call("pane.focus", pane.machine, Some(pane), about(pane.id)) {
            self.clicked = Clicked::Sent(pane, answer);
        }
        self.keep_zoom();
    }

    /// The panes of the tab.
    fn panes(&self) -> Vec<PaneId> {
        let panes = self.tab().map(|tab| place(&tab.layout, Rect::default()));
        let panes = panes.into_iter().flat_map(|places| places.panes);
        panes.map(|(pane, _)| pane.id).collect()
    }

    fn count(&self) -> usize {
        self.panes().len()
    }

    /// Of the shown tab.
    fn zoom(&self) -> Zoom {
        let zoom = self.at().and_then(|tab| self.zooms.get(&tab));
        zoom.copied().unwrap_or_default()
    }

    fn set_zoom(&mut self, zoom: Zoom) {
        if self.zoom() != zoom
            && let Some(tab) = self.at()
        {
            match zoom {
                Zoom::Off => self.zooms.remove(&tab),
                Zoom::On(_) => self.zooms.insert(tab, zoom),
            };
            self.resize();
        }
    }

    /// After a change of the tab or its focus: the zoom ends where it has to.
    fn keep_zoom(&mut self) {
        self.set_zoom(self.zoom().after(self.focus(), self.count()));
    }

    /// The places of the panes as they are drawn: a zoomed one has the whole area.
    fn zoomed<'a>(&self, mut places: Places<'a>, area: Rect) -> Places<'a> {
        if let Zoom::On(zoomed) = self.zoom() {
            places.panes.retain(|(pane, _)| pane.id == zoomed.id);
            places.panes.iter_mut().for_each(|(_, at)| *at = area);
            places.borders.clear();
        }
        places
    }

    /// `panes`: those that show, as only they are beside each other.
    fn stands<'a>(&self, panes: &[(&'a kea_client::Pane, Rect)]) -> Vec<Stand<'a>> {
        let height = |pane| {
            let running = self.running.iter().find(|one| one.id == self.on(pane))?;
            Some(match running.what {
                What::Terminal(_) => cell(self.theme.mono).1,
                What::Editor(_) => cell(self.theme.text).1,
            })
        };
        let rows = |(pane, place): &(_, Rect)| Some((*place, height(*pane)?));
        let all: Vec<_> = panes.iter().filter_map(rows).collect();
        let stands = panes.iter().map(|(pane, place)| Stand {
            pane,
            place: *place,
            rest: height(pane).map_or(0.0, |height| layout::rest((*place, height), &all)),
        });
        stands.collect()
    }

    /// Without the sidebar and the footer, and the pixels of a point.
    pub fn area(&self) -> Option<(Rect, f32)> {
        let (size, scale) = self.size?;
        Some((beside(size, self.has_sidebar), scale))
    }

    /// Whether what has the focus takes text, so that a plain Space is not the leader. A program in a
    /// terminal always does. Without a server, nobody knows.
    fn takes_text(&self, now: f64) -> bool {
        if matches!(
            self.hears,
            Hears::Panel(_)
                | Hears::Name(_)
                | Hears::Comment(_)
                | Hears::Field(..)
                | Hears::Filter(_)
                | Hears::NewProject(_)
                | Hears::Closing(_)
                | Hears::Gallery(_)
        ) {
            return true;
        }
        if self.order.waits() {
            return !self.order.awaits_empty();
        }
        match &self.empty {
            Some(empty) => empty.does.takes_text(now),
            // Its fields hear the keys by themselves.
            None if let Some(view) = self.focused_view() => {
                self.view_in(view).is_some_and(View::is_lost)
            }
            None if matches!(self.shown, Shown::Page(..)) => false,
            None => self.tab().is_some() || self.server().now().is_none(),
        }
    }

    /// Opens the panel.
    pub fn find(&mut self, lists: Lists) {
        if works(&self.machines).next().is_some() {
            // It belongs to the pane below.
            self.composed.clear();
            let panel = Panel::new(&self.machines, lists, &self.seen, &self.shortcuts.now);
            self.hear(Hears::Panel(Box::new(panel)));
        }
    }

    /// Opens the panel with a search in the project of the active pane.
    fn search(&mut self, source: PickSource, tx: &mut Tx) {
        let Some((project, _)) = self.project() else {
            return;
        };
        let elsewhere = self.name_elsewhere(project.machine).map(str::to_owned);
        let text = match source {
            PickSource::Text => self.sought.clone(),
            _ => String::new(),
        };
        let name = (&project.id.name[..], elsewhere);
        let id = project.machine.on(Some(project.id.id));
        let (search, reader) = Search::new(source, id, name, text.clone(), tx.clock());
        self.show_search(search, reader, text);
    }

    fn show_search(&mut self, search: Search, reader: search::Reader, text: String) {
        // Without a connection, the search says so.
        let machine = &self.machines[search.project.machine.0];
        machine.link.want(Want::Pick(Box::new(reader)));
        self.composed.clear();
        self.hear(Hears::Panel(Box::new(Panel::search(search, text))));
    }

    /// Opens the question that the person wants, when its pane has the keys. Else it waits as the others do, so it
    /// never takes a letter from another pane. Gives whether it opened.
    fn open_question(&mut self, tx: &mut Tx) -> bool {
        if self.opens.is_none() || self.order.waits() {
            return false;
        }
        let Some(On { machine, id: asked }) = self.opens.take() else {
            return false;
        };
        let is_free = matches!(self.hears, Hears::Leader(Leader::Off | Leader::Ended));
        let is_free = is_free && self.is_in_front;
        if !is_free || self.focus() != Some(machine.on(asked.pane)) {
            return false;
        }
        let elsewhere = self.name_elsewhere(machine).map(str::to_owned);
        let source = PickSource::Question(asked.id);
        let (mut search, reader) = Search::new(
            source,
            machine.on(None),
            ("", elsewhere),
            String::new(),
            tx.clock(),
        );
        if asked.typed {
            search.enter_from = tx.clock() + choice::UNREAD;
        }
        self.show_search(search, reader, String::new());
        true
    }

    /// Escape: the person does not want to answer. In every other list it only closes it.
    pub fn say_no(&mut self) {
        let question = self.searches().and_then(Search::question);
        self.close_panel();
        // One that is gone needs no answer.
        if let Some(question) = question.filter(|question| self.waits_for(*question)) {
            self.reply(question, Reply::No);
        }
    }

    fn waits_for(&self, question: On<QuestionId>) -> bool {
        let work = self.machines[question.machine.0].server.now();
        work.is_some_and(|work| work.questions.iter().any(|asked| asked.id == question.id))
    }

    fn reply(&mut self, question: On<QuestionId>, reply: Reply) {
        self.left = None;
        let On { machine, id } = question;
        let (name, reply) = match reply {
            Reply::Row(row) => ("row", json!(row)),
            Reply::Words(words) => ("words", json!(words)),
            Reply::No => ("no", json!(true)),
        };
        let args = [("question", json!(id)), (name, reply)];
        let args = args.map(|(name, value)| (name.to_owned(), value));
        drop(self.call("pick.answer", machine, self.focus(), Map::from_iter(args)));
    }

    /// A question that waits for the person in the active pane. One that shows is no news.
    fn says_question(&self) -> Option<String> {
        sidebar::question(&self.machines, self.focus()?)?;
        if self
            .searches()
            .is_some_and(|search| search.question().is_some())
        {
            return None;
        }
        Some(match &self.shortcuts.now.ways(Action::NextWaiting)[..] {
            "" => "A question waits. Find “Next waiting agent” to open it.".to_owned(),
            keys => format!("A question waits. {keys} opens it."),
        })
    }

    /// Of the panel, when it searches.
    pub fn search_mut(&mut self) -> Option<&mut Search> {
        self.panel().and_then(Panel::search_mut)
    }

    pub fn searches(&self) -> Option<&Search> {
        match &self.hears {
            Hears::Panel(panel) => panel.searches(),
            Hears::Leader(_)
            | Hears::Name(_)
            | Hears::Comment(_)
            | Hears::Field(..)
            | Hears::Filter(_)
            | Hears::NewProject(_)
            | Hears::Closing(_)
            | Hears::Gallery(_) => None,
        }
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// What came for the search. Gives whether there is something new to draw.
    fn take_search(&mut self, now: f64, tx: &mut Tx) -> bool {
        let has_preview = self.size.is_some_and(|(size, _)| search::has_preview(size));
        let gone = self.searches().is_some_and(|search| {
            if let Some(question) = search.question() {
                let is_known = self.machines[question.machine.0].server.now().is_some();
                return is_known && !self.waits_for(question);
            }
            let On { machine, id } = search.project;
            let work = self.machines[machine.0].server.now();
            work.is_some_and(|work| !work.projects.iter().any(|project| Some(project.id) == id))
        });
        let is_silent = self.searches().is_some_and(|search| {
            let server = &self.machines[search.project.machine.0].server;
            server.trouble().is_some()
        });
        // Somebody answered it elsewhere. Who types here now must not type into the pane below.
        let is_question = self
            .searches()
            .is_some_and(|search| search.question().is_some());
        if gone && is_question && !self.is_in_front {
            self.close_panel();
            return true;
        }
        let Some(search) = self.search_mut() else {
            return false;
        };
        let (mut is_new, is_other) = search.take(now, is_silent, has_preview);
        if gone {
            is_new |= search.is_over();
        }
        if let Some(next) = search.next_look() {
            tx.wake_at_key(SEARCH, next);
        }
        if is_other {
            tx.scroll_into_view(format!("found-{}", search.step(0)));
        }
        is_new
    }

    /// Opens the panel with the folders of this machine, to make a project from one.
    pub fn open_folder(&mut self, machine: At, tx: &mut Tx) {
        self.find_folder(machine, PickedFor::Open, tx);
    }

    /// The same panel, for whatever one needs a folder.
    pub fn find_folder(&mut self, machine: At, purpose: PickedFor, tx: &mut Tx) {
        let elsewhere = self.name_elsewhere(machine).map(str::to_owned);
        self.composed.clear();
        let folders = Folders::new(machine, elsewhere, purpose);
        self.hear(Hears::Panel(Box::new(Panel::open_folder(folders))));
        self.list_folders(tx);
    }

    pub fn folders(&self) -> Option<&Folders> {
        match &self.hears {
            Hears::Panel(panel) => panel.folders(),
            Hears::Leader(_)
            | Hears::Name(_)
            | Hears::Comment(_)
            | Hears::Field(..)
            | Hears::Filter(_)
            | Hears::NewProject(_)
            | Hears::Closing(_)
            | Hears::Gallery(_) => None,
        }
    }

    /// Asks the server for the folder in the field, when that is another one than before.
    pub fn list_folders(&mut self, tx: &mut Tx) {
        let Some((folders, typed)) = self.panel().and_then(Panel::folders_mut) else {
            return;
        };
        let machine = folders.machine;
        let Some(folder) = folders.typed(typed) else {
            return;
        };
        let args = [
            ("folder".to_owned(), json!(folder)),
            ("all".to_owned(), json!(true)),
        ];
        let answer = self.call("pick.folders", machine, None, Map::from_iter(args));
        if let Some((folders, _)) = self.panel().and_then(Panel::folders_mut) {
            folders.asks(folder, answer, tx.clock());
        }
    }

    /// Goes on in the folder that is chosen in the panel.
    pub fn look_into_chosen(&mut self, tx: &mut Tx) {
        if let Some(folder) = self.folders().and_then(Folders::into) {
            self.pick(Choice::Into(folder), tx);
        }
    }

    /// What came for the folders. Gives whether there is something new to draw.
    fn take_folders(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some((folders, typed)) = self.panel().and_then(Panel::folders_mut) else {
            return false;
        };
        let (is_new, opens) = folders.take(typed, now);
        if let Some(next) = folders.next_look() {
            tx.wake_at_key(SEARCH, next);
        }
        if let Some(folder) = opens {
            let machine = folders.machine;
            self.pick(Choice::Project(machine, folder), tx);
        }
        is_new
    }

    fn fail_folders(&mut self, why: String) {
        if let Some((folders, _)) = self.panel().and_then(Panel::folders_mut) {
            folders.failed(why);
        }
    }

    /// A person chose this folder in the panel.
    fn chose_folder(&mut self, machine: At, folder: String, tx: &mut Tx) {
        let then = self.panel().and_then(Panel::folders_mut);
        match then.map(|(folders, _)| std::mem::replace(&mut folders.purpose, PickedFor::Open)) {
            Some(PickedFor::Add(mut dialog)) => {
                dialog.add(folder);
                self.back_to_new(*dialog, tx);
            }
            Some(PickedFor::Setting(setting)) => {
                self.close_panel();
                self.set_setting(setting, &folder);
            }
            Some(PickedFor::Open) | None => self.open_project(machine, &folder, tx),
        }
    }

    /// Goes to the project of this folder, or makes it. The panel stays until it is there.
    fn open_project(&mut self, machine: At, folder: &str, tx: &mut Tx) {
        let args = [("folder".to_owned(), json!(folder))];
        let answer = self.call("project.open", machine, None, Map::from_iter(args));
        if answer.is_none() {
            return self.fail_folders("Not connected.".to_owned());
        }
        if let Some((folders, _)) = self.panel().and_then(Panel::folders_mut) {
            folders.begins();
        }
        self.wait(To::NewTab, machine, answer, tx);
    }

    /// As far as the window knows.
    pub fn projects(&self, machine: At) -> &[Project] {
        let work = self.machines[machine.0].server.last();
        work.map_or(&[], |work| &work.projects)
    }

    fn edit(&mut self, edit: Edit, tx: &mut Tx) {
        // The page has no pane for a file.
        self.leave_page(tx);
        let Some(pane) = self.focus().filter(|pane| pane.machine == edit.machine) else {
            return;
        };
        let mut args = about(pane.id);
        args.insert("file".to_owned(), json!(edit.file));
        args.insert("reuse".to_owned(), json!(!edit.is_split));
        args.extend(edit.line.map(|line| ("line".to_owned(), json!(line))));
        args.extend(
            edit.column
                .map(|column| ("column".to_owned(), json!(column))),
        );
        args.extend(edit.row.map(|row| ("row".to_owned(), json!(row))));
        let answer = self.call("pane.edit", pane.machine, Some(pane), args);
        self.wait(To::NewPane, pane.machine, answer, tx);
    }

    /// Opens a file that this window reads, in the shown tab. Only this machine has it, so when the window shows
    /// another one, or no tab, it goes to the first tab here. Without any, the folder of the file becomes a project.
    pub fn edit_own(&mut self, file: PathBuf, line: Option<u64>, tx: &mut Tx) {
        self.leave_page(tx);
        let folder = file.parent().unwrap_or(&file).as_os_str().to_owned();
        let edit = Edit {
            machine: HERE,
            file: file.into_os_string().into(),
            line,
            column: None,
            row: None,
            is_split: false,
        };
        if self.at().is_some_and(|tab| tab.machine == HERE) {
            return self.edit(edit, tx);
        }
        let work = self.machines[HERE.0].server.now();
        let Some(tab) = work.map(|work| tabs(work).next().map(|tab| tab.id)) else {
            let why = "This file is on the machine of the window, and its Kea is not connected.";
            return self.complain(why, tx.clock());
        };
        match tab {
            Some(tab) => {
                self.go(HERE.on(tab), None, tx);
                self.edit(edit, tx);
            }
            None => {
                let args = [("folder".to_owned(), json!(Text::from(folder)))];
                let answer = self.call("project.open", HERE, None, Map::from_iter(args));
                self.wait(To::NewTab, HERE, answer, tx);
                // It is kept until the tab is there.
                self.does(Did::Chose(Choice::Edit(edit)), tx);
            }
        }
    }

    pub fn panel(&mut self) -> Option<&mut Panel> {
        match &mut self.hears {
            Hears::Panel(panel) => Some(panel),
            Hears::Leader(_)
            | Hears::Name(_)
            | Hears::Comment(_)
            | Hears::Field(..)
            | Hears::Filter(_)
            | Hears::NewProject(_)
            | Hears::Closing(_)
            | Hears::Gallery(_) => None,
        }
    }

    /// The key that closes it can still be held, and its repeats are not for the program.
    pub fn close_panel(&mut self) {
        // It waits again.
        self.left = self.searches().and_then(Search::question).or(self.left);
        // Without a folder, it is the box of a new project again.
        let dialog = self.panel().and_then(Panel::waiting_project);
        self.hears = match dialog {
            Some(dialog) => Hears::NewProject(Box::new(dialog)),
            None => Hears::Leader(Leader::Ended),
        };
    }

    /// A person chose this in the panel.
    pub fn pick(&mut self, choice: Choice, tx: &mut Tx) {
        match &choice {
            Choice::Into(folder) => {
                if let Some(panel) = self.panel() {
                    panel.look_into(folder);
                    tx.scroll_into_view("found-0");
                }
                return self.list_folders(tx);
            }
            // It closes when the project is there.
            Choice::Project(..) => {}
            Choice::Answer(question, reply) => {
                // Without a connection the words would be lost, and the panel says why nothing happens.
                if self.waits_for(*question) {
                    self.close_panel();
                    self.reply(*question, reply.clone());
                }
                return;
            }
            _ => self.close_panel(),
        }
        self.does(Did::Chose(choice), tx);
    }

    /// The questions of the editors, and the command line of the active one. `size`: of the window.
    fn cards(&self, panes: &[Stand], size: (f32, f32), shows: &Shows) -> Vec<El> {
        let mut cards = Vec::new();
        for Stand { pane, place, rest } in panes {
            let id = self.on(pane);
            let running = self.running.iter().find(|running| running.id == id);
            // Without its connection nobody could close it. The text of a comment is in this window.
            let is_connected = running.is_some_and(|one| *one.contact() == Contact::Showing);
            let writing = match &self.hears {
                Hears::Comment(writing) if writing.pane == id => Some(writing),
                _ => None,
            };
            let running = running.filter(|_| is_connected || writing.is_some());
            let Some((running, What::Editor(editor))) = running.map(|one| (one, &one.what)) else {
                continue;
            };
            let is_active = Some(id) == self.focus();
            let shows = Shows {
                rest: *rest,
                ..self.shows(running, is_active, shows)
            };
            let home = Home {
                place: *place,
                window: size,
                line: editor.sees(*place, &shows),
                is_active,
            };
            if let Some(asked) = editor.asked.as_ref().filter(|_| is_connected) {
                cards.extend(panel::question(asked, id, &home, &shows));
            } else if let Some(writing) = writing {
                let target = editor.target(*place, &shows);
                // Without a line that one sees, it is at the bottom.
                let target = target.unwrap_or(*place);
                cards.push(writing.view(*place, target, shows.theme));
            } else if is_active
                && matches!(self.hears, Hears::Leader(_))
                && let own = editor.cards(id, *place, size, &shows)
                && !own.is_empty()
            {
                cards.extend(own);
            } else if let Some(line) = editor.command()
                && is_active
                && command::is_in_panel(&line)
                && matches!(self.hears, Hears::Leader(_) | Hears::Name(_))
            {
                cards.push(panel::command_line(&line, &home, &shows));
            }
        }
        cards
    }

    /// Whether the key hints show. They have the corner of the notes, which give way meanwhile.
    fn has_hints(&self) -> bool {
        matches!(self.hears, Hears::Leader(Leader::Waits(_))) || !self.editor_hints().is_empty()
    }

    /// What can follow a half-typed command in the pane that has the keys.
    fn editor_hints(&self) -> Vec<Hint> {
        let running = (self.running.iter()).find(|running| Some(running.id) == self.focus());
        match running.map(|running| (&running.what, running.contact())) {
            Some((What::Editor(editor), Contact::Showing)) => editor.hints(),
            _ => Vec::new(),
        }
    }

    /// Whether a key that somebody still holds does nothing in the pane that has the keys.
    fn ignores(&self, does: Option<InList>) -> bool {
        let running = (self.running.iter()).find(|running| Some(running.id) == self.focus());
        // It was for the program that ended.
        if running
            .is_some_and(|running| matches!(running.contact(), Contact::Over(_) | Contact::Gone(_)))
        {
            return true;
        }
        let Some(What::Editor(editor)) = running.map(|running| &running.what) else {
            return false;
        };
        let asked = editor.asked.as_ref();
        asked.is_some_and(|asked| match does {
            Some(does) => does.steps().is_none(),
            None => asked.ignores_repeats(),
        })
    }

    /// Somebody clicked something over this pane.
    pub fn click_pane(&mut self, pane: On<PaneId>, tx: &mut Tx) {
        if let Some(tab) = self.at() {
            self.click(tab, Some(pane), tx);
        }
    }

    pub fn pick_answer(&mut self, pane: On<PaneId>, at: usize, tx: &mut Tx) {
        self.click_pane(pane, tx);
        let now = tx.clock();
        if let Some(What::Editor(editor)) = self.what(pane) {
            editor.pick(at, now);
        }
    }

    /// The mouse is here over the text of an editor, or left it.
    fn point(&mut self, pane: On<PaneId>, at: Option<(Spot, PointerEvent)>, tx: &mut Tx) {
        // Nothing else is over the text or has the keys.
        let is_calm = self.has_clipboard(pane) && matches!(self.hears, Hears::Leader(_));
        let on_text = at.as_ref().map(|(_, event)| (event.x, event.y));
        let at = at.filter(|(_, event)| is_calm && !event.pressing);
        let now = tx.clock();
        if let Some(What::Editor(editor)) = self.what(pane) {
            editor.links.at = on_text;
            let next = editor.point(at.map(|(spot, event)| (spot, (event.x, event.y))), now);
            next.into_iter()
                .for_each(|next| tx.wake_at_key(POINTS, next));
        }
        if self.holds_link == Held::No {
            tx.live_only();
        }
    }

    pub fn hover_card(&mut self, pane: On<PaneId>, is_there: bool, tx: &mut Tx) {
        let now = tx.clock();
        if let Some(What::Editor(editor)) = self.what(pane) {
            let next = editor.hover_card(is_there, now);
            next.into_iter()
                .for_each(|next| tx.wake_at_key(POINTS, next));
        }
    }

    pub fn open_faults(&mut self, pane: On<PaneId>, row: u16, tx: &mut Tx) {
        self.click_pane(pane, tx);
        if let Some(What::Editor(editor)) = self.what(pane) {
            editor.open_faults(row);
        }
    }

    pub fn take_fix(&mut self, pane: On<PaneId>, card: u64, does: card::Does, tx: &mut Tx) {
        self.click_pane(pane, tx);
        match (does, self.what(pane)) {
            (card::Does::Fix(fix), Some(What::Editor(editor))) => editor.take_fix(Some(card), fix),
            (card::Does::Fix(_), _) => {}
            (card::Does::Give, _) => self.ask_person("editor.give", pane, tx),
        }
    }

    /// The person chooses the agent, in a question of the server.
    fn ask_person(&mut self, command: &'static str, pane: On<PaneId>, tx: &mut Tx) {
        // The question of the last time can still wait.
        if self.sends.is_some() {
            return self.act(Action::NextWaiting, tx);
        }
        let answer = self.call(command, pane.machine, Some(pane), about(pane.id));
        self.sends = answer.map(|answer| (pane.machine, answer));
    }

    /// Takes a row of the menu of a completion.
    pub fn choose_row(&mut self, pane: On<PaneId>, nth: usize, text: String, tx: &mut Tx) {
        self.click_pane(pane, tx);
        if let Some(What::Editor(editor)) = self.what(pane) {
            editor.choose(nth, text);
        }
    }

    pub fn turn_menu(&mut self, pane: On<PaneId>, rows: f32) {
        if let Some(What::Editor(editor)) = self.what(pane) {
            editor.turn_menu(rows);
        }
    }

    /// A link in a text that a language server wrote, or in a file.
    pub fn open_link(&mut self, url: &str, tx: &mut Tx) {
        if markdown::is_link(url) && tx.open_url(url).is_err() {
            self.complain("This link is not whole.", tx.clock());
        }
    }

    /// The mouse or the keys came to a row of the sidebar, or left it.
    pub fn peek(&mut self, row: About, is_there: bool, tx: &mut Tx) {
        let now = tx.clock();
        self.is_at_sidebar |= is_there;
        match is_there {
            true => self
                .peek
                .enter(row, now, || about::read(&self.machines, row)),
            false => self.peek.leave(row, now),
        }
        if let Some(next) = self.peek.next() {
            tx.wake_at_key(PEEK, next);
        }
    }

    /// `pane`: the one with the notes, or `None` for those of the window.
    pub fn hover_notes(&mut self, pane: Option<On<PaneId>>, is_there: bool, tx: &mut Tx) {
        let now = tx.clock();
        if let Some(said) = self.said(pane) {
            said.hover(is_there, now);
        }
    }

    fn said(&mut self, pane: Option<On<PaneId>>) -> Option<&mut Said> {
        let Some(pane) = pane else {
            return Some(self.said.get_mut());
        };
        let running = self.running.iter_mut().find(|running| running.id == pane);
        running.map(Running::said)
    }

    fn show_messages(&mut self, pane: On<PaneId>, tx: &mut Tx) {
        self.click_pane(pane, tx);
        let own = self
            .notices()
            .filter(|(at, one)| notices::pane(*at, one) == Some(pane));
        let own: Vec<_> = own.map(|(_, one)| one.id).collect();
        self.mark(pane.machine, &own, None);
        match self.what(pane) {
            Some(What::Editor(editor)) => editor.show_messages(),
            _ => self.complain("This pane has no editor.", tx.clock()),
        }
    }

    /// Does what the note with this number offers.
    pub fn take_offer(&mut self, pane: Option<On<PaneId>>, number: u64, tx: &mut Tx) {
        match self.notice_of(pane, number) {
            Some(id) => self.does(Did::Chose(Choice::Notice(id, Some(1))), tx),
            None => self.complain("This notification is gone.", tx.clock()),
        }
    }

    /// Somebody clicked beside the command line.
    pub fn leave_command(&mut self) {
        let now = self.typed_at;
        if let Some(What::Editor(editor)) = self.focus().and_then(|pane| self.what(pane)) {
            editor.send(Did::Key(kea_term::Key::ESCAPE), None, now);
        }
    }

    /// Goes so many rows down in the list of the command line, or up.
    pub fn step_command(&mut self, steps: isize, tx: &mut Tx) {
        let key = if steps < 0 { "up" } else { "down" };
        for _ in 0..steps.unsigned_abs() {
            self.does(Did::Key(key.parse().expect("the name of a key")), tx);
        }
    }

    /// The wheel over that list goes through it, a row for each notch.
    pub fn wheel_command(&mut self, event: &WheelEvent, tx: &mut Tx) {
        let ticks = event.ticks.filter(|_| !event.precise);
        self.turned -= ticks.unwrap_or(event.dy / OFFER);
        let steps = self.turned.trunc();
        self.turned -= steps;
        self.step_command(steps as isize, tx);
    }

    fn go_to_waiting(&mut self, to: Waiting, asks: Option<On<Question>>, tx: &mut Tx) {
        match to {
            Waiting::Shown(tab, pane) => self.go(tab, Some(pane), tx),
            Waiting::Hidden(pane) => self.bring_back(pane, tx),
        }
        self.opens = asks;
        self.open_question(tx);
    }

    /// A click on an agent that waits for the person.
    pub fn go_to_waiting_agent(&mut self, pane: On<PaneId>, tx: &mut Tx) {
        self.hear(Hears::Leader(Leader::Off));
        if let Some((to, _)) = sidebar::find(&self.machines, pane) {
            self.go_to_waiting(to, sidebar::question(&self.machines, pane), tx);
        }
    }

    /// Of the first project in the sidebar that has this name and one.
    fn go_to_orchestrator(&mut self, project: &str, tx: &mut Tx) {
        let is_there = |at: At| self.machines[at.0].server.now().is_some();
        let blocks = sidebar::standing(&self.machines, &self.bottom);
        let named = blocks.iter().filter(|block| block.name() == project);
        let lead = named
            .flat_map(|block| team::leads(&block.members))
            .find(|pane| is_there(pane.machine));
        match lead {
            Some(pane) => self.go_to_waiting_agent(pane, tx),
            None => {
                let why = format!("No project “{project}” with an orchestrator is here.");
                self.complain(&why, tx.clock());
            }
        }
    }

    fn bring_back(&mut self, pane: On<PaneId>, tx: &mut Tx) {
        let answer = self.call("pane.show", pane.machine, self.focus(), about(pane.id));
        self.wait(To::Back(pane.id), pane.machine, answer, tx);
    }

    /// The cross. While a program starts in the pane, the close comes after it, as with the leader.
    fn cross(&mut self, pane: On<PaneId>, tx: &mut Tx) {
        self.hear(Hears::Leader(Leader::Off));
        match self.starts_in(pane) {
            true => self.does(Did::Chose(Choice::Close(pane)), tx),
            false => self.close(pane, tx),
        }
    }

    fn close(&mut self, pane: On<PaneId>, tx: &mut Tx) {
        let answer = self.call("pane.close", pane.machine, Some(pane), about(pane.id));
        if self.focus() == Some(pane) {
            self.wait(To::Next, pane.machine, answer, tx);
        }
    }

    /// Until the answer is in, the keys wait.
    pub fn wait(&mut self, to: To, machine: At, answer: Option<Answer>, tx: &mut Tx) {
        if let Some(answer) = answer {
            let now = tx.clock();
            self.order.wait(to, machine, answer, now);
            if let (_, Some(next)) = self.order.look(now) {
                tx.wake_at_key(ORDER, next);
            }
        }
    }

    /// Does what a key of the person calls. The pane with the keys is "this pane".
    fn calls(&mut self, call: Call, tx: &mut Tx) {
        let focus = self.focus();
        match call {
            Call::Act(action) => self.act(action, tx),
            Call::Page(plugin) => self.turn_page(&plugin, tx),
            Call::Orchestrator(project) => self.go_to_orchestrator(&project, tx),
            Call::Program(program, side) => {
                if let Some(pane) = focus {
                    let mut args = about(pane.id);
                    args.insert("direction".to_owned(), json!(side));
                    args.insert("program".to_owned(), json!(program));
                    let answer = self.call("pane.split", pane.machine, focus, args);
                    self.wait(To::NewPane, pane.machine, answer, tx);
                }
            }
            Call::Server(words) => {
                let machine = focus.map_or(self.shown.machine(), |pane| pane.machine);
                if let Err(why) = self.ask_server(&words, machine, focus, tx) {
                    self.complain(&clean(&why), tx.clock());
                }
            }
            Call::Kea(words) => {
                let (profile, wake) = (self.changes.profile.clone(), self.changes.wake.clone());
                let failed = self.failed.0.clone();
                std::thread::spawn(move || {
                    if let Err(why) = call::run(&profile, &words) {
                        let _ = failed.send(why);
                        wake();
                    }
                });
            }
        }
    }

    /// The keys wait when they go to another pane, and nobody else then. `focus`: "this pane". An error is for the person.
    pub fn ask_server(
        &mut self,
        words: &[OsString],
        machine: At,
        focus: Option<On<PaneId>>,
        tx: &mut Tx,
    ) -> Result<Option<Answer>, String> {
        let link = &self.machines[machine.0].link;
        let not_connected = || "Not connected.".to_owned();
        let commands = link.commands.borrow().clone().ok_or_else(not_connected)?;
        let caller = Caller {
            // As in `KEA_PANE`: the worker says in which project a name of a pane is meant.
            pane: focus.map(|pane| {
                let worker = self
                    .project()
                    .and_then(|(project, _)| project.id.worker.clone());
                let worker = worker.map(|worker| format!("@{}", worker.as_str()));
                format!("{}{}", pane.id.0, worker.unwrap_or_default()).into()
            }),
            folder: (focus.and_then(|pane| self.shown_pane(pane)))
                .map(|pane| OsString::from(pane.folder.clone()).into()),
            is_far: machine != HERE,
            is_key: call::is_key,
        };
        let asks = call::asks(words, &commands, &caller);
        let (command, args) = asks.map_err(|why| match focus {
            // Its words are for a command line.
            None if why.starts_with("<pane> is missing") => NEEDS_PANE.to_owned(),
            _ => why,
        })?;
        let own = caller.pane.as_ref().and_then(|own| own.to_str());
        let own = own.map(|own| json!(words::pane(own, None)));
        let moves_keys = match &command[..] {
            "pane.focus" => true,
            "pane.close" | "pane.end" | "pane.hide" => args.get("pane") == own.as_ref(),
            _ => false,
        };
        let failed = self.failed.0.clone();
        let failed = Box::new(move |why| drop(failed.send(why)));
        let answer = self.want(command.into(), machine, args, failed);
        let answer = answer.ok_or_else(not_connected)?;
        if moves_keys {
            self.wait(To::Next, machine, Some(answer), tx);
            return Ok(None);
        }
        Ok(Some(answer))
    }

    fn act(&mut self, action: Action, tx: &mut Tx) {
        let focus = self.focus();
        match action {
            Action::Split(direction) => {
                if let Some(pane) = focus {
                    let mut args = about(pane.id);
                    args.insert("direction".to_owned(), json!(direction));
                    args.insert("app".to_owned(), json!("empty"));
                    let answer = self.call("pane.split", pane.machine, focus, args);
                    self.wait(To::NewPane, pane.machine, answer, tx);
                }
            }
            Action::Focus(side) => {
                let (Some(pane), Some(layout), Some((area, _))) =
                    (focus, self.layout(), self.area())
                else {
                    return;
                };
                let panes = place(&layout, area).panes;
                let from = panes.iter().find(|(at, _)| at.id == pane.id);
                let next = from.and_then(|(_, from)| layout::neighbour(&panes, from, side));
                if let Some(next) = next {
                    self.choose(pane.machine.on(next));
                    self.keep_empty(tx.clock());
                    self.went(tx.clock());
                }
            }
            Action::Close | Action::CloseTab if matches!(self.shown, Shown::Page(..)) => {
                self.close_page(tx)
            }
            Action::Close => {
                if let Some(pane) = focus {
                    self.close(pane, tx);
                }
            }
            Action::CloseTab => {
                if let Some(tab) = self.at() {
                    self.close_for_good(Closes::Tab(tab), tx);
                }
            }
            Action::RemoveProject => {
                if let Some((project, _)) = self.project() {
                    let project = project.machine.on(project.id.id);
                    self.close_for_good(Closes::Project(project), tx);
                }
            }
            Action::ArchiveProject => {
                if let Some((project, _)) = self.project() {
                    let project = project.machine.on(project.id.id);
                    self.close_for_good(Closes::Archive(project), tx);
                }
            }
            Action::Archived => self.find(Lists::Archived),
            Action::NewTab => {
                // Without a tab, there is no other project to mean.
                let Some(project) = self.project().map(|(project, _)| project) else {
                    return;
                };
                self.new_tab(project.machine.on(project.id.id), tx);
            }
            Action::OpenFolder => self.open_folder(self.shown.machine(), tx),
            // The command panel has it for the others.
            Action::NewProject => self.new_project(HERE, tx),
            Action::NextTab => self.step(1, tx),
            Action::PreviousTab => self.step(-1, tx),
            Action::Find => self.find(Lists::Everything),
            Action::Files => self.search(PickSource::Files, tx),
            Action::Text => self.search(PickSource::Text, tx),
            Action::Pick(source) => self.search(source, tx),
            Action::List => {
                if let Some(pane) = self.focus() {
                    self.search(PickSource::List(pane.id), tx);
                }
            }
            Action::Changed => {
                if let Some(pane) = self.focus() {
                    self.search(PickSource::ChangedAt(pane.id), tx);
                }
            }
            Action::Hidden => {
                if let Some((project, _)) = self.project() {
                    self.find(Lists::Hidden(project.machine.on(project.id.id)));
                }
            }
            Action::NextWaiting => {
                let next = sidebar::next_waiting(&self.machines, focus, self.left);
                if let Some((to, asks)) = next {
                    self.go_to_waiting(to, asks, tx);
                }
            }
            // The server knows what is selected and which agent is meant.
            Action::Mention => {
                if let Some(pane) = focus {
                    drop(self.call("editor.mention", pane.machine, focus, Map::new()));
                }
            }
            Action::Comment => self.write_comment(tx.clock()),
            Action::SendComments => {
                if let Some(pane) = focus {
                    self.ask_person("comment.send", pane, tx);
                }
            }
            Action::RestoreComments => {
                if let Some(pane) = focus {
                    let args = Map::from_iter([("from".to_owned(), json!(pane.id))]);
                    drop(self.call("comment.restore", pane.machine, focus, args));
                }
            }
            Action::Page | Action::Hints => {
                if let Some(pane) = focus {
                    let name = match action {
                        Action::Hints => "editor.hints",
                        _ => "editor.page",
                    };
                    let args = Map::from_iter([("pane".to_owned(), pane.id.0.into())]);
                    drop(self.call(name, pane.machine, focus, args));
                }
            }
            // To choose it is the yes. Without an editor here, the pane says why not.
            Action::Colours => {
                if let Some(pane) = focus {
                    let mut args = about(pane.id);
                    args.insert("get".to_owned(), json!(true));
                    drop(self.call("editor.colours", pane.machine, focus, args));
                }
            }
            Action::Copy => self.copy(tx),
            Action::Notices => self.find_notices(),
            Action::Messages => {
                if let Some(pane) = focus {
                    self.show_messages(pane, tx);
                }
            }
            Action::Name => {
                if let Some(pane) = focus {
                    self.name_pane(pane);
                }
            }
            Action::Lead => {
                if let Some(pane) = focus {
                    let mut args = about(pane.id);
                    let project = self.project().map(|(project, _)| project.id.orchestrator);
                    if project.flatten() == Some(pane.id) {
                        args.insert("off".to_owned(), json!(true));
                    }
                    drop(self.call("pane.orchestrator", pane.machine, focus, args));
                }
            }
            Action::Review => {
                let shown = focus.and_then(|pane| self.shown_pane(pane));
                let is_review = shown.is_some_and(|pane| match &pane.content {
                    Content::Editor(editor) => editor.reviews.is_some(),
                    _ => false,
                });
                if is_review {
                    return self.act(Action::Compare, tx);
                }
                if let Some(pane) = focus {
                    let answer = self.call("editor.review", pane.machine, focus, about(pane.id));
                    self.wait(To::NewTab, pane.machine, answer, tx);
                }
            }
            Action::Compare => {
                if let Some(pane) = focus {
                    self.ask_person("editor.compare", pane, tx);
                }
            }
            Action::Setup => {
                if let Some(pane) = focus {
                    let answer = self.call("editor.setup", pane.machine, focus, about(pane.id));
                    self.wait(To::NewPane, pane.machine, answer, tx);
                }
            }
            // An editor asks about text that is not saved. Without one here, the pane says what is in the way.
            Action::Restart => match focus.map(|pane| (pane, self.what(pane))) {
                Some((pane, Some(What::Editor(_)))) => {
                    let mut args = about(pane.id);
                    args.insert("ask".to_owned(), json!(true));
                    drop(self.call("editor.restart", pane.machine, focus, args));
                }
                Some((pane, _)) => {
                    drop(self.call("editor.restart", pane.machine, focus, Map::new()));
                }
                None => {}
            },
            Action::Theme => self.find_theme(tx),
            Action::Zoom => self.set_zoom(self.zoom().turn(focus, self.count())),
            Action::Sidebar if self.size.is_some_and(|((w, _), _)| w < LEAST.0) => {}
            Action::Sidebar => {
                self.has_sidebar = !self.has_sidebar;
                self.resize();
            }
            Action::Fold => {
                if let Some(block) = self.block_in_front() {
                    let head = block.head();
                    self.turn_project(head, tx);
                }
            }
            Action::ProjectUp => self.shift_project(-1),
            Action::ProjectDown => self.shift_project(1),
            Action::ProjectTop => self.fix_project(Standing::Top),
            Action::ProjectBottom => self.fix_project(Standing::Bottom),
            Action::Local => {
                if let Some((project, _)) = self.project() {
                    let mut args = Map::new();
                    args.insert("project".to_owned(), json!(project.id.id));
                    if project.id.place.is_local() {
                        args.insert("off".to_owned(), json!(true));
                    }
                    // Such as what to do without a login.
                    let failed = self.failed.0.clone();
                    let failed = Box::new(move |why| drop(failed.send(why)));
                    drop(self.want("project.local".into(), project.machine, args, failed));
                }
            }
            Action::Settings => self.open_page(tx),
            Action::Tasks => self.open_tasks(tx),
            Action::TurnTasks => self.turn_tasks(),
            Action::FindTask => self.find_task(tx),
            Action::EndTask => self.end_task(tx),
            Action::FreeTask => self.free_task(tx),
            Action::CancelTask => self.cancel_task(tx),
            Action::SettingsFile => self.edit_own(self.paths.settings.clone(), None, tx),
            Action::Keys => self.edit_own(self.paths.keys.clone(), None, tx),
        }
    }

    /// Fixes the project of the shown tab there, or brings it back to the list when it stands there.
    fn fix_project(&mut self, to: Standing) {
        let block = self.block_in_front();
        if let Some((stands, key)) = block.and_then(|block| Some((block.stands, block.key()?))) {
            let to = if stands == to { Standing::List } else { to };
            self.move_project(&key, Landing::Into(to.section()));
        }
    }

    /// The projects of the sidebar, in its order.
    fn project_places(&self) -> Vec<(Standing, ProjectKey)> {
        let blocks = sidebar::standing(&self.machines, &self.bottom).into_iter();
        let places = blocks.filter_map(|block| Some((block.stands, block.key()?)));
        places.collect()
    }

    /// Those that stand there.
    fn keys_in(&self, stands: Standing) -> Vec<ProjectKey> {
        let places = self.project_places().into_iter();
        let own = places.filter(|(one, _)| *one == stands);
        own.map(|(_, key)| key).collect()
    }

    fn standing_of(&self, project: &ProjectKey) -> Option<Standing> {
        let mut places = self.project_places().into_iter();
        places.find_map(|(stands, key)| (key == *project).then_some(stands))
    }

    /// Those at the bottom come up and go back: see [`Bottom`]. Gives whether one did.
    fn look_at_bottom(&mut self, now: f64, tx: &mut Tx) -> bool {
        let front = self.block_in_front().and_then(|block| block.key());
        let is_held = self.is_at_sidebar && self.has_sidebar
            || tx.active_app_drag().is_some()
            || matches!(self.hears, Hears::Name(_));
        let (moved, next) = (self.bottom).look(&self.machines, front.as_ref(), is_held, now);
        if let Some(next) = next {
            tx.wake_at_key(BOTTOM, next);
        }
        if moved {
            self.shut_bottom();
            self.glides = true;
            tx.animated();
        }
        moved
    }

    /// One that left the bottom comes back there as one row.
    fn shut_bottom(&mut self) {
        let open = self.bottom.open.and_then(|open| self.block_of(open));
        if !open.is_some_and(|block| block.stands == Standing::Bottom) {
            self.bottom.open = None;
        }
    }

    /// The project of the shown tab, as the sidebar has it.
    fn block_in_front(&self) -> Option<Block<'_>> {
        let (project, _) = self.project()?;
        self.block_of(project.machine.on(project.id.id))
    }

    fn block_of(&self, project: On<ProjectId>) -> Option<Block<'_>> {
        let mut blocks = sidebar::standing(&self.machines, &self.bottom).into_iter();
        blocks.find(|block| block.has(project))
    }

    /// Folds a project, or opens it.
    pub fn turn_project(&mut self, project: On<ProjectId>, tx: &mut Tx) {
        let Some(block) = self.block_of(project) else {
            return;
        };
        let (key, is_folded) = (block.key(), block.is_folded(self.bottom.open));
        match (block.stands.section(), key) {
            (Section::Bottom, key) => {
                self.bottom.open = is_folded.then_some(project);
                // The bottom can be too low for all that opens there.
                if let Some(key) = key {
                    tx.scroll_into_view(sidebar::place_of(&key));
                }
            }
            (Section::Top | Section::List, Some(key)) => {
                let mut args = Map::new();
                if is_folded {
                    args.insert("off".to_owned(), json!(true));
                }
                self.change_project("project.fold", &key, args);
            }
            (Section::Top | Section::List, None) => {}
        }
    }

    /// The server of this machine keeps how the sidebar is, also for the projects of the others.
    fn change_project(
        &self,
        command: &'static str,
        project: &ProjectKey,
        mut args: Map<String, Value>,
    ) {
        args.insert("project".to_owned(), json!(project));
        let among = self.project_places().into_iter().map(|(_, key)| key);
        args.insert("among".to_owned(), json!(among.collect::<Vec<_>>()));
        let failed = self.failed.0.clone();
        let failed = Box::new(move |why| drop(failed.send(why)));
        drop(self.want(command.into(), HERE, args, failed));
    }

    /// Where a project lands that somebody holds there. `is_below`: over the lower half of another one. One that is up
    /// has no place of its own in the list, so what is held over it lands at the end of the others.
    pub fn lands(&self, project: &ProjectKey, over: &HeldOver, is_below: bool) -> Option<Landing> {
        let (stands, other) = match over {
            HeldOver::Above => {
                let top = self.keys_in(Standing::Top);
                return Landing::new((Section::Top, &top), project, 0);
            }
            HeldOver::End(Section::Top) => (Standing::Top, None),
            HeldOver::End(Section::List) => (Standing::List, None),
            HeldOver::End(Section::Bottom) => (Standing::Bottom, None),
            HeldOver::Project(other) => match self.standing_of(other)? {
                Standing::Up => (Standing::List, None),
                stands => (stands, Some(other)),
            },
        };
        let all = self.keys_in(stands);
        let at = other.and_then(|other| all.iter().position(|key| key == other));
        let to = at.map_or(all.len(), |at| at + usize::from(is_below));
        // It is there already.
        let stays = stands == Standing::List && to == all.len();
        if stays && self.standing_of(project) == Some(Standing::Up) {
            return None;
        }
        Landing::new((stands.section(), &all), project, to)
    }

    pub fn move_project(&mut self, project: &ProjectKey, landing: Landing) {
        let is_back = match &landing {
            Landing::Into(section) => *section == Section::Bottom,
            Landing::Before(other) | Landing::After(other) => {
                self.standing_of(other) == Some(Standing::Bottom)
            }
        };
        let (to, value) = match landing {
            Landing::Before(next) => ("before", json!(next)),
            Landing::After(last) => ("after", json!(last)),
            Landing::Into(Section::Top) => ("fixed_top", json!(true)),
            Landing::Into(Section::Bottom) => ("bottom", json!(true)),
            Landing::Into(Section::List) => ("top", json!(true)),
        };
        let args = Map::from_iter([(to.to_owned(), value)]);
        self.change_project("project.move", project, args);
        if is_back {
            self.bottom.put(project);
        }
    }

    /// Drops the project also where the desktop takes the keys for a moment when somebody lets go, as Sway does: Rune
    /// ends the drag when the keys go, and that is before it hears of the drop.
    fn keeps_drag(&mut self, has_keys: bool, now: f64) {
        if !has_keys {
            self.cut = self.landing.clone().map(|dragged| (dragged, now));
        } else if let Some(((project, landing), went)) = self.cut.take()
            && now - went < AWAY
        {
            self.move_project(&project, landing);
        }
    }

    /// Moves the project of the shown tab by one place among those that stand there.
    fn shift_project(&mut self, by: isize) {
        let block = self.block_in_front();
        let Some((stands, key)) = block.and_then(|block| Some((block.stands, block.key()?))) else {
            return;
        };
        let all = self.keys_in(stands);
        let at = all.iter().position(|one| *one == key);
        // The place after the next one is two further on.
        let to = at.and_then(|at| at.checked_add_signed(if by < 0 { by } else { by + 1 }));
        let to = to.filter(|to| *to <= all.len());
        if let Some(landing) = to.and_then(|to| Landing::new((stands.section(), &all), &key, to)) {
            self.move_project(&key, landing);
        }
    }

    /// The project of the shown tab, and the place of the tab in it. Without a tab, the first project of the
    /// machine that shows.
    pub fn project(&self) -> Option<(On<&Project>, usize)> {
        let machine = self.shown.machine();
        let shown = match self.shown {
            Shown::Page(_, before) => before.tab,
            _ => self.tab().map(|tab| tab.id),
        };
        let mut projects = (self.server().last().into_iter()).flat_map(|work| &work.projects);
        let found = projects.find_map(|project| {
            let at = (project.tabs.iter()).position(|tab| Some(tab.id) == shown)?;
            Some((machine.on(project), at))
        });
        let works = works(&self.machines);
        // Never a project of another machine than the one that shows.
        let mut works = works.filter(|(at, ..)| *at == machine);
        found.or_else(|| works.find_map(|(at, _, work)| Some((at.on(work.projects.first()?), 0))))
    }

    /// Goes to the next row of the same project in the sidebar: a tab, or an agent below its orchestrator. After the
    /// last one comes the first.
    fn step(&mut self, by: isize, tx: &mut Tx) {
        // The page is beside the tab from before.
        if matches!(self.shown, Shown::Page(..)) {
            return self.leave_page(tx);
        }
        let next = self.project().and_then(|(project, _)| {
            let on = project.machine.on(project.id.id);
            let blocks = sidebar::blocks(&self.machines);
            let block = blocks.iter().find(|block| block.has(on))?;
            team::step(&self.machines, &block.members, self.focus(), by)
        });
        if let Some((tab, pane)) = next {
            self.go(tab, pane, tx);
        }
    }

    /// Goes to a tab and gives the keys to this pane of it, if they are still there.
    pub fn go(&mut self, tab: On<TabId>, pane: Option<On<PaneId>>, tx: &mut Tx) {
        let work = self.machines[tab.machine.0].server.last();
        let before = self.shown;
        if work.is_some_and(|work| tabs(work).any(|there| there.id == tab.id)) {
            self.show(Shown::Tab(tab), tx.clock());
            self.keep_zoom();
        }
        let is_there = |pane: &On<PaneId>| {
            let layout = self.tab().map(|tab| &tab.layout);
            pane.machine == self.shown.machine() && layout.is_some_and(|l| has(l, pane.id))
        };
        if let Some(pane) = pane.filter(is_there) {
            self.choose(pane);
        }
        self.reveal(before, tx);
        self.keep_empty(tx.clock());
        if self.at() == Some(tab) && pane.is_none_or(|pane| self.focus() == Some(pane)) {
            self.went(tx.clock());
        }
    }

    /// Goes where a command wants it to: to a tab, such as after `:tabnew` in an editor, when it is there, or to a page. Only
    /// the machine of the shown tab may ask for it: another one would take the keys away from what the person does.
    fn goes(&mut self, tx: &mut Tx) -> bool {
        for at in (0..self.machines.len()).map(At) {
            let is_own = self.shown.machine() == at;
            let has_tab = matches!(self.shown, Shown::Tab(_));
            let Machine { link, server, .. } = &mut self.machines[at.0];
            if !link.shows.has_changed().unwrap_or(false) {
                continue;
            }
            let wanted = link.shows.borrow().clone();
            let is_there = |tab| server.last().is_some_and(|w| tabs(w).any(|t| t.id == tab));
            match wanted {
                // The state with it comes later.
                Some(Goes::Tab(tab)) if is_own && has_tab && !is_there(tab) => {}
                Some(Goes::Tab(tab)) if is_own && has_tab => {
                    link.shows.mark_unchanged();
                    self.go(at.on(tab), None, tx);
                    return true;
                }
                Some(Goes::Page { page, account }) if is_own => {
                    link.shows.mark_unchanged();
                    self.go_to_page(page.as_deref(), account.as_deref(), tx);
                    return true;
                }
                _ => link.shows.mark_unchanged(),
            }
        }
        false
    }

    /// Scrolls the sidebar to the shown tab, when it is another one than before.
    fn reveal(&self, before: Shown, tx: &mut Tx) {
        if let Shown::Tab(tab) = self.shown
            && self.shown != before
        {
            tx.scroll_into_view(sidebar::key(&self.machines, tab, self.focus()));
        }
    }

    /// Each terminal and each editor gets the size of its place.
    fn resize(&mut self) {
        let Some((area, scale)) = self.area() else {
            return;
        };
        let (mono, text) = (cell(self.theme.mono), cell(self.theme.text));
        let places = self.layout().map_or(Vec::new(), |layout| {
            let panes = place(&layout, area).panes.into_iter();
            // Those behind a zoomed one keep their size, so nothing in them moves.
            let places = panes.map(|(pane, at)| {
                let is_zoomed = self.zoom() == Zoom::On(self.on(pane));
                (self.on(pane), if is_zoomed { area } else { at })
            });
            places.collect()
        });
        for (pane, at) in places {
            let running = self.running.iter_mut().find(|t| t.id == pane);
            match running.map(|running| &mut running.what) {
                Some(What::Terminal(terminal)) => {
                    terminal.fit(layout::size(at, layout::ROOM, mono, scale))
                }
                Some(What::Editor(editor)) => {
                    let Size { cols, rows, .. } = layout::size(at, layout::ROOM, text, scale);
                    editor.fit(EditorRoom {
                        size: Cells { cols, rows },
                        area: layout::cells(area, text),
                    });
                }
                None => {}
            }
        }
    }

    /// The panes that somebody ended, and that are not gone yet.
    fn ending(&self) -> Vec<On<PaneId>> {
        let Some(tab) = self.tab() else {
            return Vec::new();
        };
        let panes = place(&tab.layout, Rect::default()).panes.into_iter();
        let ending = panes.filter(|(pane, _)| {
            matches!(&pane.content, Content::Terminal(program) if program.state == Life::Ending)
        });
        ending.map(|(pane, _)| self.on(pane)).collect()
    }

    fn focused(&mut self) -> Option<&mut Running> {
        let focus = self.focus()?;
        self.running.iter_mut().find(|t| t.id == focus)
    }

    /// What is left of a gesture on the trackpad ends.
    fn stop(&mut self) {
        for running in &mut self.running {
            running.stop();
        }
    }

    /// Sends what somebody typed.
    fn send(&mut self, mut did: Did, tx: &mut Tx) {
        self.stop();
        if let Some(view) = self.focused_view() {
            return self.view_hears(view, &did, tx);
        }
        let does = match &did {
            Did::Key(key) => self.shortcuts.now.in_list(key),
            Did::Text(_) | Did::Paste(_) | Did::Chose(_) => None,
        };
        let in_card = match &did {
            Did::Key(key) => self.shortcuts.now.in_card(key),
            Did::Text(_) | Did::Paste(_) | Did::Chose(_) => None,
        };
        let line = 3.0 * self.theme.font.line_height;
        if let Some(What::Editor(editor)) = self.focused().map(|running| &mut running.what)
            && let Some((key, heard)) = editor.in_card(in_card, line)
        {
            match heard {
                Heard::Passes => {}
                Heard::Scrolls(by) => return tx.scroll_by_f64(key, None, Some(by.into())),
                Heard::Pages(pages) => return tx.scroll_page(key, pages),
                Heard::Chooses(at) => return tx.scroll_into_view(format!("fix-{at}")),
                Heard::Closes => did = Did::Key(kea_term::Key::ESCAPE),
                Heard::Takes(card::Does::Fix(fix)) => return editor.take_fix(None, fix),
                Heard::Takes(card::Does::Give) => {
                    let pane = self.focus();
                    return pane.map_or((), |pane| self.ask_person("editor.give", pane, tx));
                }
            }
        }
        let is_whole = matches!(did, Did::Key(kea_term::Key::ENTER));
        self.half_line = self.focus().filter(|_| !is_whole);
        let is_emptying = matches!(&did, Did::Key(key) if keys::empties(key));
        // Only an agent gets many: in a program such as nano, Ctrl+U pastes.
        let times = match self.agent(self.focus()) {
            Some(agent) if agent.app.is_some() => ROWS_OF_A_PROMPT,
            _ => 1,
        };
        if let Some(terminal) = self.focused() {
            let now = tx.clock();
            // On a Mac, Neovim knows no Cmd+Backspace. Elsewhere it gets the key as before.
            if !(is_emptying && terminal.empty(times)) {
                if is_emptying && cfg!(target_os = "macos") {
                    return;
                }
                terminal.send(did, does, now);
            }
            if let What::Editor(editor) = &terminal.what
                && let Some(asked) = &editor.asked
            {
                tx.scroll_into_view(format!("choice-{}", asked.at));
            }
            tx.hold_frame(ANSWER);
            self.typed_at = now;
            self.is_at_sidebar = false;
        }
    }

    /// Tells the editor that has the keys now. A window that is not in front takes nothing from who types in
    /// another one.
    fn enter(&mut self) {
        let focus = self.focus();
        let before = self.entered;
        let running = self.running.iter().find(|t| Some(t.id) == focus);
        // Before its first picture, and after a lost connection, it hears it again when it is there.
        let is_there = running.is_none_or(|running| *running.contact() == Contact::Showing);
        self.entered = focus.filter(|_| self.is_in_front && is_there);
        if self.entered != before
            && self.entered.is_some()
            && let Some(What::Editor(editor)) = running.map(|running| &running.what)
        {
            editor.enter();
        }
    }

    /// Whether what runs in a pane reaches the clipboard: only while the pane has the keys, because a plugin of Neovim
    /// can ask for it at any time, and any output can set it.
    fn has_clipboard(&self, pane: On<PaneId>) -> bool {
        self.is_in_front && self.focus() == Some(pane)
    }

    fn give(&mut self, pane: On<PaneId>, answer: oneshot::Sender<String>, text: String) {
        if self.has_clipboard(pane)
            && let Some(What::Editor(editor)) = self.what(pane)
        {
            editor.give(answer, text);
        }
    }

    /// The window gets the focus of the system, or loses it.
    fn fronts(&mut self, has: bool, tx: &mut Tx) {
        // A window that nobody sees can have no frames, so these waited.
        self.take_copies(tx);
        self.is_in_front = has;
    }

    /// The panes that the person sees now: none, when the window is not in front.
    fn in_view(&self) -> Vec<On<PaneId>> {
        let Some(layout) = self.layout().filter(|_| self.is_in_front) else {
            return Vec::new();
        };
        let places = self.zoomed(place(&layout, Rect::default()), Rect::default());
        places.panes.iter().map(|(pane, _)| self.on(pane)).collect()
    }

    /// Keeps which agents that ended their work the person saw: those in view while the window is in front. It is
    /// this window that knows it, also for the panes of other machines. Gives whether that changed.
    fn look_at_done(&mut self) -> bool {
        // `None`: its machine says nothing, so nothing is known to have changed.
        let is_done = |machines: &[Machine], pane: On<PaneId>| {
            let work = machines[pane.machine.0].server.last()?;
            let mut statuses = work.statuses.iter();
            Some(
                statuses
                    .any(|one| one.pane == pane.id && one.reported.status == ProgramStatus::Done),
            )
        };
        let count = self.seen.len();
        // A new end counts again.
        let machines = &self.machines;
        self.seen
            .retain(|pane| is_done(machines, *pane).unwrap_or(true));
        let mut changed = self.seen.len() != count;
        for pane in self.in_view() {
            if is_done(&self.machines, pane) == Some(true) {
                changed |= self.seen.insert(pane);
            }
        }
        changed
    }

    /// Takes what programs copied. Only that of the pane with the keys counts, and the rest never comes later.
    fn take_copies(&mut self, tx: &mut Tx) {
        for running in &self.running {
            let What::Terminal(terminal) = &running.what else {
                continue;
            };
            let copied = terminal.copied();
            if !self.has_clipboard(running.id) {
                continue;
            }
            if let Some(text) = copied.clipboard {
                tx.copy(text);
            }
            if let Some(text) = copied.selection {
                tx.offer_primary_selection(move |_: &Window| text.clone());
            }
        }
    }

    fn answer(&mut self, tx: &mut Tx) {
        self.take_copies(tx);
        let mut asks = Vec::new();
        for running in &mut self.running {
            if let What::Editor(editor) = &mut running.what {
                asks.extend(editor.asks.drain(..).map(|asks| (running.id, asks)));
            }
        }
        for (pane, asks) in asks {
            match asks {
                Asks::Copy(Register::Clipboard, text) => self.editor_copies(pane, text, tx),
                Asks::Copy(Register::Selection, text) => {
                    tx.offer_primary_selection(move |_: &Window| text.clone());
                }
                // Who went on meanwhile types somewhere else.
                Asks::List if self.is_in_front && self.focus() == Some(pane) => {
                    if matches!(self.hears, Hears::Leader(_)) {
                        self.search(PickSource::List(pane.id), tx);
                    }
                }
                Asks::Link(url) if self.is_in_front && self.focus() == Some(pane) => {
                    self.open_link(&url, tx);
                }
                Asks::List | Asks::Link(_) => {}
                // It hears that the answer went, and pastes nothing.
                Asks::Paste(..) if !self.has_clipboard(pane) => {}
                // The text comes later, and the keys can be somewhere else then.
                Asks::Paste(Register::Clipboard, answer) => {
                    tx.read_clipboard(move |s: &mut Window, content, _| {
                        s.give(pane, answer, content.text().to_owned());
                    });
                }
                Asks::Paste(Register::Selection, answer) => {
                    tx.read_primary_selection(move |s: &mut Window, text, _| {
                        s.give(pane, answer, text.unwrap_or_default());
                    });
                }
            }
        }
    }

    /// The left or the middle button on an editor, or on what floats over it.
    fn mouse(&mut self, pane: On<PaneId>, spot: Spot, drag: &Drag, tx: &mut Tx) {
        let is_own = match self.what(pane) {
            Some(What::Editor(editor)) => editor.is_own(spot),
            _ => false,
        };
        if is_own && self.follows(pane, drag, tx) {
            return;
        }
        if drag.phase == Phase::Down {
            if let Some(What::Editor(editor)) = self.what(pane) {
                editor.hold(spot);
            }
            self.stop();
            if let Some(tab) = self.at() {
                self.click(tab, Some(pane), tx);
            }
        }
        let is_there = self.focus() == Some(pane) && !self.order.waits();
        if let Some(What::Editor(editor)) = self.what(pane)
            // Neovim would take a click as an answer.
            && editor.asked.is_none()
        {
            editor.drag(spot, drag, tx.button(), is_there);
            tx.hold_frame(ANSWER);
        }
    }

    /// A button on a terminal. All but the left one are only for a program that asked for the mouse.
    fn press(&mut self, pane: On<PaneId>, drag: &Drag, tx: &mut Tx) {
        if self.follows(pane, drag, tx) {
            return;
        }
        let mouse = Mouse::new(drag, tx.button(), tx.mods());
        let is_heard = match self.what(pane) {
            Some(What::Terminal(terminal)) => {
                mouse.button == PointerButton::Primary || terminal.gives_mouse(mouse.has_shift)
            }
            _ => false,
        };
        if drag.phase == Phase::Down && is_heard {
            self.stop();
            if let Some(tab) = self.at() {
                self.click(tab, Some(pane), tx);
            }
        }
        let cell = cell(self.theme.mono);
        let now = tx.clock();
        let released = mouse.at;
        let Some(What::Terminal(terminal)) = self.what(pane) else {
            return;
        };
        let (step, took) = terminal.drag(&mouse, cell, now);
        if let Some(next) = step.next {
            tx.wake_at(next);
        }
        if !step.changed {
            tx.live_only();
        }
        match took {
            Some(Took::Text(text)) => {
                self.copy_and_say(text.clone(), Some(pane), Some(released), tx);
                // Where the system has such a clipboard, as on Linux. The middle button pastes it.
                tx.offer_primary_selection(move |_: &Window| text.clone());
            }
            Some(Took::Image(name)) if !drag.cancelled() => self.open_image(pane, name, now),
            Some(Took::Image(_)) | None => {}
        }
    }

    /// The mouse moved over a terminal, without a button.
    fn hover(&mut self, pane: On<PaneId>, event: PointerEvent, tx: &mut Tx) {
        let cell = cell(self.theme.mono);
        if !event.pressing
            && let Some(What::Terminal(terminal)) = self.what(pane)
        {
            terminal.hover((event.x, event.y), tx.mods(), cell);
        }
        if self.holds_link == Held::No {
            tx.live_only();
        }
    }

    /// Puts a text that Kea itself took into the clipboard, and says so. What a program copies by itself does not
    /// come here: it has its own words for it. `point`: from the corner of the pane under its title.
    pub fn copy_and_say(
        &mut self,
        text: String,
        of: Option<On<PaneId>>,
        point: Option<(f32, f32)>,
        tx: &mut Tx,
    ) {
        tx.copy(text);
        let point = point.zip(of.and_then(|_| self.room(of)));
        let at = point.map(|((x, y), room)| (room.x + x, room.y + TITLE + y));
        let until = tx.clock() + copied::STAYS;
        self.copied = Some(Copied {
            of,
            at: at.unwrap_or(self.pressed_at),
            until,
        });
        tx.wake_at_key(COPIED, until);
    }

    /// The place of a pane in the window. `None`: of no pane, so all beside the sidebar. Also `None` when the
    /// pane is not in view.
    fn room(&self, of: Option<On<PaneId>>) -> Option<Rect> {
        let (area, _) = self.area()?;
        let Some(of) = of else {
            return Some(area);
        };
        let layout = self.layout()?;
        let places = self.zoomed(place(&layout, area), area);
        let mut panes = places.panes.iter();
        panes
            .find(|(pane, _)| self.on(pane) == of)
            .map(|(_, at)| *at)
    }

    /// Neovim also copies what was never selected, such as a deleted line where its clipboard takes all. Only of
    /// a selection the window says a word.
    fn editor_copies(&mut self, pane: On<PaneId>, text: String, tx: &mut Tx) {
        let cell = cell(self.theme.mono);
        let selected = match self.what(pane) {
            Some(What::Editor(editor)) => editor.selected(cell),
            _ => None,
        };
        match selected {
            Some(end) => self.copy_and_say(text, Some(pane), end, tx),
            None => tx.copy(text),
        }
    }

    /// Copies what is selected in the pane that has the keys.
    fn copy(&mut self, tx: &mut Tx) {
        // Of a card. Nothing else in the window is a text that one can select.
        if let Some(selected) = tx.text_selection() {
            let text = selected.text().to_owned();
            return self.copy_and_say(text, self.focus(), None, tx);
        }
        let cell = cell(self.theme.mono);
        let focus = self.focus();
        match self.focused().map(|running| &mut running.what) {
            Some(What::Editor(editor)) => editor.copy(tx.clock()),
            Some(What::Terminal(terminal)) => {
                let end = terminal.selection_end(cell);
                if let Some(text) = terminal.selected() {
                    self.copy_and_say(text, focus, end, tx);
                }
            }
            None => {}
        }
    }

    /// As far as the person wants the wheel to go. With a key held it can be a mapping, and that runs once for a notch.
    /// Not with Shift on a terminal, where it scrolls back.
    fn scaled(&self, event: &WheelEvent, is_editor: bool) -> WheelEvent {
        let held = event.mods;
        if held.ctrl || held.alt || (held.shift && is_editor) {
            return *event;
        }
        let by = self.settings.now.scroll.sensitivity as f32;
        let mut event = *event;
        event.dx *= by;
        event.dy *= by;
        event.ticks = event.ticks.map(|ticks| ticks * by);
        event.ticks_x = event.ticks_x.map(|ticks| ticks * by);
        event
    }

    /// The wheel or the trackpad over a pane. `spot`: in an editor.
    fn wheel(
        &mut self,
        pane: On<PaneId>,
        spot: Option<Spot>,
        event: &WheelEvent,
        is_calm: bool,
        tx: &mut Tx,
    ) -> bool {
        let now = tx.clock();
        #[cfg(feature = "timing")]
        crate::timing::wheel::heard(event, tx.input_time());
        let event = &self.scaled(event, spot.is_some());
        let program = (self.running.iter().find(|t| t.id == pane)).map(|t| t.program);
        let (_, height) = cell(self.theme.text);
        let mut changed = false;
        for running in &mut self.running {
            let is_showing = *running.contact() == Contact::Showing;
            let step = match &mut running.what {
                What::Terminal(terminal) if running.id == pane => {
                    let (_, height) = cell(self.theme.mono);
                    terminal.wheel(event, height, is_calm, is_showing, now)
                }
                What::Editor(editor) if running.id == pane => match spot {
                    Some(spot) => editor.wheel(spot, event, is_calm, now),
                    None => continue,
                },
                // The one beside it scrolls along in a diff.
                What::Editor(editor)
                    if running.id.machine == pane.machine && Some(running.program) == program =>
                {
                    editor.goes_along(event, height, is_calm, now)
                }
                _ => continue,
            };
            changed |= step.changed;
            if let Some(next) = step.next {
                tx.wake_at(next);
            }
        }
        if !changed {
            tx.live_only();
        }
        true
    }

    pub fn what(&mut self, pane: On<PaneId>) -> Option<&mut What> {
        let running = self.running.iter_mut().find(|t| t.id == pane)?;
        Some(&mut running.what)
    }

    fn drag(&mut self, border: &Border, drag: &mut Drag) {
        let along = match border.between.axis {
            kea_client::Axis::Row => drag.dx,
            kea_client::Axis::Column => drag.dy,
        };
        self.moving = match (&self.moving, drag.phase) {
            (Moving::No, Phase::Down) => Moving::Held(border.clone(), border.moved(0.0)),
            (Moving::Held(start, _), Phase::Move) => {
                Moving::Held(start.clone(), start.moved(along))
            }
            (Moving::Held(start, _), Phase::Up) if !drag.cancelled => {
                let moved = start.moved(along);
                let grows = moved.grows();
                let sent = grows.and_then(|(pane, direction, by)| self.grow(pane, direction, by));
                sent.map_or(Moving::No, |answer| Moving::Sent(moved, answer))
            }
            (Moving::Held(..), _) => Moving::No,
            (Moving::No | Moving::Sent(..), _) => return,
        };
        self.resize();
    }

    fn grow(&self, pane: PaneId, direction: Direction, by: f64) -> Option<Answer> {
        let pane = self.shown.machine().on(pane);
        let mut args = about(pane.id);
        args.insert("direction".to_owned(), json!(direction));
        args.insert("by".to_owned(), json!(by));
        self.call("pane.resize", pane.machine, Some(pane), args)
    }

    fn new_tab(&mut self, project: On<kea_client::ProjectId>, tx: &mut Tx) {
        let args = [
            ("project".to_owned(), json!(project.id)),
            ("app".to_owned(), json!("empty")),
        ];
        let answer = self.call(
            "tab.new",
            project.machine,
            self.focus(),
            Map::from_iter(args),
        );
        self.wait(To::NewTab, project.machine, answer, tx);
    }

    /// `machine`: whose server does it. `pane`: it says what went wrong. `None`: there is no connection any
    /// more.
    pub fn call(
        &self,
        command: &'static str,
        machine: At,
        pane: Option<On<PaneId>>,
        args: Map<String, Value>,
    ) -> Option<Answer> {
        let terminal = self.running.iter().find(|t| Some(t.id) == pane);
        let failed: Box<dyn FnOnce(String) + Send> = match terminal {
            Some(terminal) => Box::new(terminal.trouble()),
            None => Box::new(|_| {}),
        };
        self.want(command.into(), machine, args, failed)
    }

    fn want(
        &self,
        command: Cow<'static, str>,
        machine: At,
        args: Map<String, Value>,
        failed: Box<dyn FnOnce(String) + Send>,
    ) -> Option<Answer> {
        let (done, answer) = oneshot::channel();
        let sent = self.machines[machine.0].link.want(Want::Call {
            command,
            args,
            failed,
            done,
        });
        sent.then_some(Answer(answer))
    }

    /// The title bar, and the terminal or the list under it. `size`: of the pane. `buttons`: what those of the window
    /// take of it, at the left and the right end of the bar.
    fn pane(
        &self,
        pane: &kea_client::Pane,
        size: (f32, f32),
        is_at_top: bool,
        buttons: (f32, f32),
        shows: &Shows,
    ) -> El {
        let (theme, id) = (&self.theme, self.on(pane));
        let is_active = Some(id) == self.focus();
        let agent = self.agent(Some(id));
        let empty = self.empty.as_ref().filter(|empty| empty.pane == id);
        let does = empty.map(|empty| &empty.does);
        let has_list = matches!(pane.content, Content::Empty)
            || does.is_some_and(|does| !matches!(does, Does::Taken { .. }));
        // One that starts shows its list until it runs.
        let content = match has_list {
            true => &Content::Empty,
            false => &pane.content,
        };
        let runs = agent::runs(content, agent);
        let title = (self.name_of(id, pane))
            .or_else(|| self.name_in_tab(id))
            .or_else(|| agent::folder(content, self.home_of(id.machine).as_deref()))
            .unwrap_or_else(|| runs.clone());
        let close = cross(format!("Close {title}"), is_active, theme);
        let close = close.on_press(move |s: &mut Window, tx: &mut Tx| {
            s.cross(id, tx);
        });
        let zoomed = (self.zoom() == Zoom::On(id)).then(|| {
            let says = format!("zoomed, {} more", self.count() - 1);
            (advance(&says, theme.font), says)
        });
        let says_zoomed = |says: String| {
            let says = text(says).font(theme.font).color(rgb(theme.quiet));
            says.ml(ZOOMED)
        };
        let frame = col()
            .w_full()
            .h_full()
            .clip_corners([0.0; 4])
            .hover_group()
            .press_on_down()
            .on_press(move |s: &mut Window, tx: &mut Tx| {
                if let Some(tab) = s.at() {
                    s.click(tab, Some(id), tx);
                }
            });
        // An empty one that asks nobody yet is quiet.
        let is_awake = match has_list {
            true => does.is_some_and(|does| !matches!(does, Does::Unasked)),
            false => is_active,
        };
        let status = agent.map(|agent| agent.status);
        let sign = Sign::of(content, agent).view(status, is_awake, theme);
        let sign = match status {
            Some(status) => sign.role("img").label(agent::word(status)),
            None => sign,
        };
        let in_header = theme.on(&theme.grounds.content);
        let (font, color) = match is_awake {
            true => (theme.medium, in_header.ink),
            false => (theme.medium, in_header.quiet),
        };
        let left = title_left(buttons);
        let files = Files::of([content]);
        // Between the sign and what is right of the name.
        let room = {
            let zoomed = zoomed.as_ref().map_or(0.0, |(width, _)| ZOOMED + width);
            let ends = 2.0 * 24.0 + STEP + layout::INNER - 8.0 + buttons.1;
            size.0 - (left + 20.0 + STEP - OVER) - zoomed - ends
        };
        let room_for_field = room - files.width();
        let is_named = matches!(&self.hears, Hears::Name(naming) if naming.pane == id);
        // The field has the place of the cross then.
        let close = (!is_named || room_for_field >= naming::NARROWEST).then_some(close);
        // The project, where the name keeps its room beside it. Panes beside each other would all say the same one.
        let project = self.project().map(|(project, _)| &project.id.name[..]);
        let project = project
            .filter(|_| !is_named && self.count() == 1)
            .and_then(|project| {
                let says = format!("{project} / ");
                let wide = advance(&says, theme.font).ceil();
                let fits = wide + advance(&title, theme.medium).ceil() <= room_for_field;
                fits.then_some((says, wide))
            });
        let room_for_name = room_for_field - project.as_ref().map_or(0.0, |(_, wide)| *wide);
        let project = project.map(|(says, _)| {
            let says = text(says).font(theme.font).color(rgb(in_header.quiet));
            says.nowrap().ml(STEP - OVER)
        });
        let (title_room, detail, state, words) = match is_named {
            true => (room_for_field, None, Vec::new(), Vec::new()),
            false => self.beside_title(pane, &title, room_for_name, &in_header),
        };
        let name = match &self.hears {
            Hears::Name(naming) if naming.pane == id => {
                naming.field(runs, font, room_for_field, theme)
            }
            _ => {
                let name = text(title.clone()).font(font).color(rgb(color));
                name.max_w(title_room).truncate()
            }
        };
        let more = tools::more(&title, is_active, theme);
        let more = more.on_press(move |s: &mut Window, tx: &mut Tx| {
            s.click_pane(id, tx);
            s.find(Lists::Pane);
        });
        let bar = bar(buttons);
        // An only pane is the active one without a sign.
        let bar = match is_active && self.count() > 1 {
            true => bar.fill(rgb(theme.grounds.header)),
            false => bar,
        };
        let gap = if project.is_some() { 0.0 } else { STEP - OVER };
        let bar = bar
            .child(sign)
            .children(project)
            .child(name.ml(gap))
            .children(files.view(theme))
            .children(zoomed.map(|(_, says)| says_zoomed(says)))
            .children(state)
            .children(detail)
            .child(spacer())
            .children(words)
            .child(more)
            .children(close);
        let bar = bar
            // Without this, the first press of the two would not reach the pane.
            .press_on_down()
            .on_background_press(move |s: &mut Window, tx: &mut Tx| s.click_pane(id, tx))
            .on_double_press(move |s: &mut Window, _: &mut Tx| s.name_pane(id));
        // The headers at the top are the title bar of the window too.
        let bar = match is_at_top {
            true => bar.on_drag(move_window),
            false => bar,
        };
        if has_list {
            return frame.child(choice::show(
                choice::Shown {
                    pane: id,
                    is_active: is_awake,
                    bar,
                    opens: &self.shortcuts.now.opens,
                    chosen: match does {
                        Some(Does::Starts { key }) => Some(*key),
                        _ => None,
                    },
                    says: does.map_or(Vec::new(), |does| does.says(self.order.says())),
                    size,
                },
                theme,
            ));
        }
        let terminal = self.running.iter().find(|terminal| terminal.id == id);
        let body = terminal.map(|running| {
            let shows = self.shows(running, is_active, shows);
            let body = el().w_full().grow(1.0).min_h(0.0).clip_corners([0.0; 4]);
            let opacity = if is_active { 1.0 } else { choice::QUIET };
            match &running.what {
                What::Terminal(terminal) => {
                    let is_calm = shows.is_calm;
                    let body = match terminal.gives_mouse(false) {
                        true => body,
                        false => body.cursor(Cursor::Text),
                    };
                    body.key("text")
                        .on_pointer_move_local(move |s: &mut Window, event, tx| {
                            s.hover(id, event, tx)
                        })
                        .on_hover_change(move |s: &mut Window, is_there, _: &mut Tx| {
                            if !is_there && let Some(What::Terminal(terminal)) = s.what(id) {
                                terminal.links.at = None;
                            }
                        })
                        .fill(rgb(terminal.background()))
                        .pointer_buttons([
                            PointerButton::Primary,
                            PointerButton::Middle,
                            PointerButton::Secondary,
                            PointerButton::Back,
                            PointerButton::Forward,
                        ])
                        .on_drag(move |s: &mut Window, drag, tx| s.press(id, drag, tx))
                        .on_wheel(move |s: &mut Window, event: WheelEvent, tx| {
                            s.wheel(id, None, &event, is_calm, tx)
                        })
                        .on_drop_files(move |s: &mut Window, files, tx| s.drop_files(id, files, tx))
                        .on_drop_hover(move |s: &mut Window, is_over, _| {
                            // It can come to the next pane before it leaves this one.
                            if is_over {
                                s.dragged_over = Some(id);
                            } else if s.dragged_over == Some(id) {
                                s.dragged_over = None;
                            }
                        })
                        .child(terminal.view(&shows).opacity(opacity))
                        .children((self.dragged_over == Some(id)).then(|| {
                            let sign = el().absolute(0.0, 0.0).w_full().h_full();
                            sign.fill(ground::drops(theme))
                        }))
                }
                What::Editor(editor) => {
                    let (view, spot) = editor.view(&shows);
                    let body = body.child(view.opacity(opacity));
                    match spot {
                        Some(spot) => hears(body.key("text"), id, spot, shows.is_calm)
                            .cursor(Cursor::Text)
                            .on_pointer_move_local(move |s: &mut Window, event, tx| {
                                s.point(id, Some((spot, event)), tx)
                            })
                            // A fast mouse has no last move in here.
                            .on_hover_change(move |s: &mut Window, is_there, tx: &mut Tx| {
                                if !is_there {
                                    s.point(id, None, tx);
                                }
                            }),
                        None => body,
                    }
                }
            }
        });
        let view = self.view_in(in_pane(id)).filter(|_| self.has_view(id));
        let body = body.or_else(|| {
            let body = el().w_full().grow(1.0).min_h(0.0).clip_corners([0.0; 4]);
            let typing = match &self.hears {
                Hears::Field(of, name) if *of == in_pane(id) => Some(&name[..]),
                _ => None,
            };
            Some(body.child(view?.view(self, is_active, typing, theme)))
        });
        let over = self.over(pane);
        let waits = self.order.says().filter(|_| is_active);
        let notice = match &over {
            Some(Over::Goes) => None,
            Some(Over::Waits(how, _)) => Some(Cow::from(waits.unwrap_or(how))),
            None => self.notice(terminal, is_active),
        };
        let notice = notice.or_else(|| view?.notice().map(Cow::from));
        // Where Enter works, and as long as nothing else is to say.
        let command = match (&over, terminal.map(Running::contact)) {
            (Some(Over::Waits(_, Enter::Again)), Some(Contact::Gone(Some(command)))) => {
                let cell = |c: char| advance(c.encode_utf8(&mut [0; 4]), theme.mono);
                let most = (size.1 / 2.0 / theme.mono.line_height) as usize;
                in_rows(command, size.0 - 2.0 * layout::INNER, most.max(3), cell)
            }
            _ => Vec::new(),
        };
        let keys = match over {
            Some(Over::Waits(_, enter)) if is_active && waits.is_none() => {
                let closes = self.shortcuts.now.ways(Action::Close);
                let does = match enter {
                    Enter::Shell => "opens a shell here",
                    Enter::Again => "starts it again",
                };
                let mut keys = vec![("Enter".to_owned(), does)];
                if !closes.is_empty() {
                    keys.push((closes, "closes it"));
                }
                // In a narrow pane, the cross in its title is enough for that.
                let says = notice
                    .as_deref()
                    .map_or(0.0, |says| advance(says, theme.font));
                let wide = |(key, does): &(String, &str)| {
                    KEYS + advance(key, theme.key) + KEY + advance(does, theme.font)
                };
                if says + keys.iter().map(wide).sum::<f32>() > size.0 - 2.0 * layout::INNER {
                    keys.truncate(1);
                }
                keys
            }
            _ => Vec::new(),
        };
        let keys = keys.into_iter().flat_map(|(key, does): (String, &str)| {
            let key = text(key).font(theme.key).color(rgb(theme.active));
            let does = text(does.to_owned()).font(theme.font);
            [
                key.ml(KEYS),
                does.color(rgb(theme.ink)).ml(KEY).min_w(0.0).truncate(),
            ]
        });
        let notice = notice.map(|notice| {
            let says = text(notice.into_owned())
                .font(theme.font)
                .color(rgb(theme.ink));
            let line = row()
                .w_full()
                .child(match view {
                    // What helps stands at its end.
                    Some(_) => says.wrap().w_full(),
                    None => says.truncate(),
                })
                .children(keys.collect::<Vec<_>>());
            let command = command
                .iter()
                .map(|row| text(row.clone()).font(theme.mono).color(rgb(theme.active)));
            col()
                .w_full()
                .px(layout::INNER)
                .py(NOTICE)
                .fill(rgb(theme.surface))
                .border_sides([layout::HAIR, 0.0, 0.0, 0.0], ground::hair(theme))
                .children(command.collect::<Vec<_>>())
                .child(line)
        });
        // Above what the pane says about itself, and never over it.
        let below = match notice {
            Some(_) => {
                let command = command.len() as f32 * theme.mono.line_height;
                command + theme.font.line_height + 2.0 * NOTICE + layout::LINE
            }
            None => 0.0,
        };
        let notes = terminal.filter(|_| !self.has_hints()).and_then(|running| {
            let shows = self.shows(running, is_active, shows);
            match &running.what {
                What::Terminal(terminal) => {
                    terminal.notes(id, &title, (size.0, size.1 - below), &shows)
                }
                What::Editor(editor) => editor.notes(id, &title, size, below, &shows),
            }
        });
        // Else the panel has it.
        let command = terminal.and_then(|running| {
            let What::Editor(editor) = &running.what else {
                return None;
            };
            let line = editor.command()?;
            let is_small = !is_active || !command::is_in_panel(&line);
            let right = 8.0 + 24.0 + 6.0 + buttons.1;
            is_small.then(|| {
                let shows = self.shows(running, is_active, shows);
                command::small(&line, size.0, right, &shows)
            })
        });
        frame
            .child(bar)
            .children(body)
            .children(notice)
            .children(notes)
            .children(command)
    }

    /// What stands at the bottom of a pane.
    fn notice<'a>(&'a self, running: Option<&'a Running>, is_active: bool) -> Option<Cow<'a, str>> {
        let waits = self.order.says().filter(|_| is_active).map(Cow::from);
        let copies = running.and_then(|running| {
            let mut copying = self.copying.iter();
            let one = copying.find(|one| one.pane == running.id && one.is_slow)?;
            Some(format!("{} {} %", one.says, *one.percent.borrow()).into())
        });
        (waits.or(copies)).or_else(|| running.and_then(|running| running.notice(is_active)))
    }

    /// What a pane needs to draw itself. `shows`: that of the window.
    fn shows<'a>(&self, running: &Running, is_active: bool, shows: &Shows<'a>) -> Shows<'a> {
        Shows {
            pane: Some(running.id),
            cell: match running.what {
                What::Terminal(_) => shows.cell,
                What::Editor(_) => cell(shows.theme.text),
            },
            has_keys: is_active && shows.has_keys && *running.contact() == Contact::Showing,
            composed: if is_active { shows.composed } else { "" },
            ..*shows
        }
    }

    /// What the editors of the tab have over the panes. `panes`: those that show.
    fn floats(&self, panes: &[Stand], area: Rect, shows: &Shows) -> Vec<El> {
        let mut floats = Vec::new();
        for running in &self.running {
            let What::Editor(editor) = &running.what else {
                continue;
            };
            let id = running.id;
            let own = panes.iter().find(|one| self.on(one.pane) == id);
            let is_active = Some(id) == self.focus();
            let shows = Shows {
                pane: None,
                rest: own.map_or(0.0, |own| own.rest),
                ..self.shows(running, is_active, shows)
            };
            let over = editor.over(own.map(|own| own.place), area, &shows);
            floats.extend(over.into_iter().map(|(view, key, spot)| {
                hears(view, id, spot, shows.is_calm).key(format!("float-{}-{key}", id.id.0))
            }));
        }
        floats
    }

    /// How the active pane is connected. `None`: the window has no pane yet.
    #[cfg(feature = "timing")]
    pub fn contact(&self) -> Option<crate::pane::Contact> {
        let focus = self.focus()?;
        let terminal = self.running.iter().find(|t| t.id == focus)?;
        Some(terminal.contact().clone())
    }

    /// The hand did this in the active pane, at this time on the clock of the window.
    #[cfg(feature = "timing")]
    fn replay(&mut self, mut event: WheelEvent, time: f64, tx: &mut Tx) {
        event.time = Some(time);
        (event.x, event.y) = (200.0, 200.0);
        let Some(pane) = self.focus() else {
            return;
        };
        let cell = cell(self.theme.text);
        let spot = match self.what(pane) {
            Some(What::Editor(editor)) => editor.spot(cell),
            _ => None,
        };
        self.wheel(pane, spot, &event, false, tx);
    }

    /// How far the text of the active pane went, in points.
    #[cfg(feature = "timing")]
    pub fn place(&self) -> Option<f64> {
        let focus = self.focus()?;
        Some(self.running.iter().find(|t| t.id == focus)?.place())
    }

    /// What the first cell of the active pane shows, or the field of the panel over it.
    #[cfg(feature = "timing")]
    pub fn first(&self) -> Option<String> {
        if let Hears::Panel(panel) = &self.hears {
            return Some(panel.text().to_owned());
        }
        let focus = self.focus()?;
        self.running.iter().find(|t| t.id == focus)?.first()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::layout::tests::{nested, pane, split};
    use crate::link::Link;
    use crate::pane::Half;
    use crate::pane::Reader;
    use crate::shortcuts::{Keys, START};
    use crate::view::diff::Holds;
    use base64::Engine as _;
    use base64::prelude::BASE64_STANDARD;
    use kea_client::{
        Axis, Cause, Computer, HiddenPane, Level, LinkIs, ProjectId, Reason, Refused,
    };
    use rune_kit_core::diff::{LineRef, Side};
    use tokio::sync::{mpsc, watch};

    fn no() -> Refused {
        Refused {
            id: None,
            reason: Reason::Command,
            cause: Some(Cause::NotFound),
            why: "no such program".to_owned(),
        }
    }

    pub fn tab(id: u64, panes: &[u64]) -> Tab {
        let layout = match panes {
            [one] => pane(*one),
            _ => split(Axis::Row, panes.iter().map(|id| (1000, pane(*id)))),
        };
        Tab {
            id: TabId(id),
            name: None,
            layout: with_programs(layout),
            focus: Some(PaneId(panes[0])),
        }
    }

    pub fn project(id: u64, name: &str, tabs: Vec<Tab>) -> Project {
        Project {
            id: ProjectId(id),
            name: name.to_owned(),
            folders: Vec::new(),
            tabs,
            hidden: Vec::new(),
            comments: Vec::new(),
            notes_folder: None,
            orchestrator: None,
            remote_control: None,
            stage: Default::default(),
            worker: None,
            place: Default::default(),
        }
    }

    pub fn hidden(panes: &[u64]) -> Vec<HiddenPane> {
        let hidden = panes.iter().map(|id| match with_programs(pane(*id)) {
            Layout::Pane(pane) => HiddenPane { pane, was: None },
            Layout::Split { .. } => unreachable!(),
        });
        hidden.collect()
    }

    pub fn machine(name: &str, work: Work) -> Machine {
        let mut machine = Machine::new(name.to_owned(), Link::fake().0);
        machine.server = Server::Known(Arc::new(work));
        machine
    }

    fn name(command: Cow<'static, str>) -> &'static str {
        match command {
            Cow::Borrowed(name) => name,
            Cow::Owned(name) => name.leak(),
        }
    }

    /// Without a screen and without a server. The panes have 1000 by 660 points.
    struct Fake {
        window: rune::Runtime<Window>,
        woke: std::sync::mpsc::Receiver<()>,
        server: watch::Sender<Server>,
        wants: mpsc::UnboundedReceiver<Want>,
        /// The same for the second machine.
        other: watch::Sender<Server>,
        other_wants: mpsc::UnboundedReceiver<Want>,
        readers: Vec<(u64, Reader)>,
        editors: Vec<(u64, stream::Reader)>,
        /// Of the commands that the server did not answer.
        waits: Vec<oneshot::Sender<Result<Map<String, Value>, Refused>>>,
        now: f64,
        /// The files for the second machine.
        copies: Vec<Copies>,
        /// And those from it.
        fetches: Vec<Fetch>,
    }

    const SIDE: f32 = sidebar::WIDTH;

    /// Each pane gets a terminal.
    fn with_programs(mut layout: Layout) -> Layout {
        fn fill(layout: &mut Layout) {
            match layout {
                Layout::Pane(pane) => {
                    let program = json!({ "terminal": {
                        "program": 100 + pane.id.0, "command": "/bin/sh", "state": { "running": { "pid": 1 } },
                    }});
                    pane.content = serde_json::from_value(program).unwrap();
                }
                Layout::Split { parts, .. } => parts.iter_mut().for_each(|p| fill(&mut p.layout)),
            }
        }
        fill(&mut layout);
        layout
    }

    impl Fake {
        /// It shows a tab with this layout.
        fn new(focus: u64, layout: Layout) -> Fake {
            let mut fake = Fake::empty();
            fake.shows(focus, layout);
            // The first layout is told with the next frame.
            fake.frame();
            fake
        }

        fn empty() -> Fake {
            Fake::with(1)
        }

        /// With one machine or two.
        fn with(count: usize) -> Fake {
            let (link, server, wants) = Link::fake();
            let (second, other, other_wants) = Link::fake();
            let (wake, woke) = std::sync::mpsc::channel();
            let machines = [("mac", link), ("pc", second)];
            let machines = machines.map(|(name, link)| Machine::new(name.to_owned(), link));
            let machines = machines.into_iter().take(count).collect();
            let window = Window::new(
                (machines, Others::Open),
                Shown::First,
                Kept::new(Ok(shortcuts::start()), shortcuts::start),
                (
                    Kept::new(Ok(Settings::default()), Settings::default),
                    Kept::new(Ok(Colours::of_kea()), Colours::of_kea),
                ),
                Changes {
                    // Nobody has files for it.
                    profile: Profile::choose(Some("no-such-window".into())).unwrap(),
                    wake: Arc::new(move || {
                        let _ = wake.send(());
                    }),
                    keys: std::sync::mpsc::channel().1,
                    settings: std::sync::mpsc::channel().1,
                    logos: std::sync::mpsc::channel().1,
                    look: watch::channel(look(&Colours::of_kea())).0,
                },
                Paths {
                    keys: "/me/.config/kea-dev/keys.toml".into(),
                    settings: "/me/.config/kea-dev/settings.toml".into(),
                },
            );
            let env = rune::Env::new(true, 1.0);
            Fake {
                woke,
                window: rune::Runtime::new(window, view, (SIDE + 1000.0, 660.0), env),
                server,
                wants,
                other,
                other_wants,
                readers: Vec::new(),
                editors: Vec::new(),
                waits: Vec::new(),
                now: 0.0,
                copies: Vec::new(),
                fetches: Vec::new(),
            }
        }

        fn has(&mut self, projects: Vec<Project>) {
            let statuses = Vec::new();
            let work = Work {
                projects,
                statuses,
                ..Work::default()
            };
            self.server.send_replace(Server::Known(Arc::new(work)));
            self.frame();
        }

        fn says(&mut self, notifications: Vec<Notification>) {
            let work = self.window.state.machines[0].server.now().unwrap();
            let work = Work {
                notifications,
                ..Work::clone(work)
            };
            self.server.send_replace(Server::Known(Arc::new(work)));
            self.frame();
        }

        fn shows(&mut self, focus: u64, layout: Layout) {
            let mut tab = tab(100, &[focus]);
            tab.layout = with_programs(layout);
            self.has(vec![project(1000, "shop", vec![tab])]);
        }

        /// This pane of the only project is empty from now on.
        fn has_empty(&mut self, mut projects: Vec<Project>, empty: &[u64]) {
            fn clear(layout: &mut Layout, empty: &[u64]) {
                match layout {
                    Layout::Pane(pane) if empty.contains(&pane.id.0) => {
                        pane.content = Content::Empty
                    }
                    Layout::Pane(_) => {}
                    Layout::Split { parts, .. } => {
                        parts.iter_mut().for_each(|p| clear(&mut p.layout, empty));
                    }
                }
            }
            for tab in projects.iter_mut().flat_map(|project| &mut project.tabs) {
                clear(&mut tab.layout, empty);
            }
            self.has(projects);
        }

        /// This pane of the only project has an editor from now on.
        fn has_editor(&mut self, mut projects: Vec<Project>, pane: u64) {
            fn fill(layout: &mut Layout, id: u64) {
                match layout {
                    Layout::Pane(pane) if pane.id.0 == id => {
                        let editor = json!({ "editor": {
                            "program": 7, "command": "/usr/bin/nvim", "state": { "running": { "pid": 1 } },
                            "file": "/shop/a.rs", "window": "open",
                        }});
                        pane.content = serde_json::from_value(editor).unwrap();
                    }
                    Layout::Pane(_) => {}
                    Layout::Split { parts, .. } => {
                        parts.iter_mut().for_each(|p| fill(&mut p.layout, id));
                    }
                }
            }
            for tab in projects.iter_mut().flat_map(|project| &mut project.tabs) {
                fill(&mut tab.layout, pane);
            }
            self.has(projects);
            self.called();
        }

        fn key(&mut self, key: kea_term::Key) {
            self.window.update(|s, tx| s.does(Did::Key(key), tx));
        }

        /// The server refuses all commands that wait.
        fn refuses(&mut self) {
            self.called();
            for wait in self.waits.drain(..) {
                let _ = wait.send(Err(no()));
            }
            self.frame();
        }

        /// The connection ends.
        fn loses(&mut self) {
            self.called();
            self.waits.clear();
            self.frame();
        }

        fn frame(&mut self) {
            let now = self.now;
            self.window.update(|s, tx| {
                poll(s, now, tx);
                // This window has no event loop. Carry replies from a view to the same frame.
                while s.views.iter().any(crate::view::View::busy) {
                    self.woke
                        .recv_timeout(std::time::Duration::from_secs(12))
                        .expect("view answer");
                    s.take_views(now, tx);
                }
            });
            self.window.frame(1.0 / 60.0);
            // Rune dispatches some keys only when it draws the frame.
            if self.window.state.views.iter().any(crate::view::View::busy) {
                self.window.update(|s, tx| {
                    while s.views.iter().any(crate::view::View::busy) {
                        self.woke
                            .recv_timeout(std::time::Duration::from_secs(12))
                            .expect("view answer");
                        s.take_views(now, tx);
                    }
                });
            }
            self.now += 1.0 / 60.0;
        }

        /// So many seconds go by.
        fn waits_for(&mut self, seconds: f64) {
            for _ in 0..(seconds * 60.0) as usize {
                self.frame();
            }
        }

        /// From the left edge of the panes. Below 0 is the sidebar.
        fn mouse(&mut self, from: (f32, f32), to: (f32, f32)) {
            let [from, to] = [from, to].map(|(x, y)| (SIDE + x, y));
            self.window.pointer_move(from.0, from.1);
            self.frame();
            self.window.pointer_down(from.0, from.1);
            self.frame();
            if from != to {
                self.window.pointer_move(to.0, to.1);
                self.frame();
            }
            self.window.pointer_up(to.0, to.1);
            self.frame();
        }

        /// A click in the middle of what has this key.
        fn press(&mut self, key: &str) {
            let all = self.window.elements();
            let one = all.iter().find(|one| one.key.as_deref() == Some(key));
            let [x, y, w, h] = one.unwrap_or_else(|| panic!("no {key}")).rect;
            let at = (x + w / 2.0 - SIDE, y + h / 2.0);
            self.mouse(at, at);
        }

        fn types(&mut self, text: &str) {
            let text = text.to_owned();
            self.window.update(|s, tx| s.does(Did::Text(text), tx));
        }

        /// The commands that the window called.
        fn called(&mut self) -> Vec<(&'static str, serde_json::Value)> {
            let mut called = Vec::new();
            while let Ok(want) = self.wants.try_recv() {
                match want {
                    Want::Show(pane, reader) => self.readers.push((pane.0, *reader)),
                    Want::Edit(pane, reader) => self.editors.push((pane.0, *reader)),
                    Want::Pick(_) | Want::Copy(_) | Want::Fetch(_) | Want::Connect => {}
                    Want::Call {
                        command,
                        args,
                        done,
                        ..
                    } => {
                        self.waits.push(done);
                        called.push((name(command), args.into()));
                    }
                }
            }
            called
        }

        /// As the system gives them: `^` is the leader, Ctrl and B.
        fn presses(&mut self, keys: &str) {
            for key in keys.chars() {
                let mods = match key {
                    '^' => rune::Mods {
                        ctrl: true,
                        ..rune::Mods::NONE
                    },
                    _ => rune::Mods::NONE,
                };
                let key = rune::Key::Text(key.to_string().replace('^', "b"));
                self.window.update(|s, tx| {
                    on_key(s, &KeyEvent { key, mods }, tx);
                });
            }
        }

        /// The system says again that this key is down.
        fn holds(&mut self, key: &str) {
            self.gets(rune::Key::Text(key.to_owned()), true);
        }

        /// A key as the system gives it, also to a field.
        fn gets(&mut self, key: rune::Key, repeat: bool) {
            let mods = rune::Mods::NONE;
            let input = rune::PhysicalInput::Key {
                key: rune::PhysicalKeyCode::KeyY,
                mods,
                pressed: true,
                repeat,
                text: None,
                consumed_mods: mods,
            };
            self.window.on_key = Some(on_key);
            self.window
                .physical_key_input(input, KeyEvent { key, mods }, None);
            self.frame();
        }

        /// The last command did what it says.
        fn did(&mut self, result: Value) {
            self.called();
            let Value::Object(result) = result else {
                panic!("{result}")
            };
            // The window waits for no answer to what it only tells.
            self.waits.retain(|wait| !wait.is_closed());
            self.waits.pop().unwrap().send(Ok(result)).unwrap();
            self.frame();
        }

        /// What each pane heard: its size, and what somebody typed.
        fn heard(&mut self) -> Vec<(u64, (u16, u16), String)> {
            self.called();
            let heard = self.readers.iter_mut().map(|(pane, reader)| {
                let (size, typed) = reader.heard();
                (*pane, size.unwrap(), typed)
            });
            heard.collect()
        }

        fn typed_into(&mut self) -> Vec<u64> {
            let heard = self.heard().into_iter();
            let typed = heard.filter(|(_, _, typed)| !typed.is_empty());
            typed.map(|(pane, ..)| pane).collect()
        }
    }

    #[test]
    fn a_program_gets_the_click_that_gives_it_the_keys_and_the_release_when_it_hides() {
        let mut fake = Fake::new(1, nested());
        fake.frame();
        fake.mouse((900.0, 400.0), (900.0, 400.0));
        let four = fake.window.state.focus().unwrap();
        fake.mouse((100.0, 400.0), (100.0, 400.0));
        assert_ne!(fake.window.state.focus(), Some(four));
        let Some(What::Terminal(terminal)) = fake.window.state.what(four) else {
            panic!("no terminal");
        };
        terminal.writes("\x1b[?1002h\x1b[?1006h");
        fake.frame();
        fake.heard();
        let typed = |fake: &mut Fake| {
            let heard = fake.heard().into_iter();
            let heard = heard.filter(|(_, _, typed)| !typed.is_empty());
            let heard: Vec<_> = heard.map(|(pane, _, typed)| (pane, typed)).collect();
            assert!(heard.iter().all(|(pane, _)| *pane == 4), "{heard:?}");
            heard
                .into_iter()
                .map(|(_, typed)| typed)
                .collect::<String>()
        };
        // From there to another pane.
        fake.mouse((900.0, 400.0), (100.0, 400.0));
        let got = typed(&mut fake);
        let kinds = |got: &str| {
            let events = got.split('\x1b').skip(1);
            let kind = |event: &str| {
                (
                    event.split(';').next().unwrap().to_owned(),
                    event.ends_with('m'),
                )
            };
            events.map(kind).collect::<Vec<_>>()
        };
        let [press, drag, release] = ["[<0", "[<32", "[<0"].map(str::to_owned);
        assert_eq!(
            kinds(&got),
            [
                (press.clone(), false),
                (drag, false),
                (release.clone(), true)
            ],
        );
        assert_eq!(fake.window.state.focus(), Some(four));
        // The right button too.
        fake.window.secondary_down(SIDE + 900.0, 400.0);
        fake.frame();
        fake.window.secondary_up(SIDE + 900.0, 400.0);
        fake.frame();
        let got = kinds(&typed(&mut fake));
        assert_eq!(got, [("[<2".to_owned(), false), ("[<2".to_owned(), true)]);
        // It hides while the button is down.
        fake.window.pointer_down(SIDE + 900.0, 400.0);
        fake.frame();
        fake.shows(1, pane(1));
        fake.frame();
        fake.frame();
        assert_eq!(kinds(&typed(&mut fake)), [(press, false), (release, true)]);
    }

    #[test]
    fn a_click_with_the_key_held_opens_a_link_and_all_else_is_for_the_program() {
        let holds = |fake: &mut Fake, held: rune::Mods| {
            fake.window.hooks.on_mods = Some(|s, held, tx| s.holds(held, tx));
            let held = rune::PhysicalInput::Modifiers(held);
            fake.window.physical_input(held);
            fake.frame();
        };
        let key = rune::Mods {
            ctrl: cfg!(not(target_os = "macos")),
            logo: cfg!(target_os = "macos"),
            ..rune::Mods::CMD
        };
        let mut fake = Fake::new(1, pane(1));
        let Some(What::Terminal(terminal)) = fake.window.state.what(HERE.on(PaneId(1))) else {
            panic!("no terminal");
        };
        // The program has the mouse. The address goes on in the second row, and the third one says something else.
        let long = format!("https://a.test/{}", "x".repeat(70));
        terminal.has_cells();
        terminal.writes(&format!(
            "\x1b[?1002h\x1b[?1006h\x1b[H{long}\r\n\x1b]8;;mailto:me@a.test\x1b\\write to me\x1b]8;;\x1b\\\r\nno link here",
        ));
        fake.frame();
        fake.frame();
        fake.heard();
        // In the middle of each row, below the header.
        let row = cell(fake.window.state.theme.mono).1;
        let at = |nth: f32| (40.0, 72.0 + nth * row);
        // Without the key, the program has it all.
        fake.mouse(at(0.0), at(0.0));
        assert_eq!(fake.window.take_url_requests(), [""; 0]);
        assert_eq!(fake.typed_into(), [1]);

        holds(&mut fake, key);
        // A link whose text says something else shows where it goes at once: a quick click comes before any rest.
        let (x, y) = at(2.0);
        fake.window.pointer_move(SIDE + x, y);
        fake.waits_for(0.1);
        let shows = fake.window.help_tooltip().map(|(says, _)| says);
        assert_eq!(shows, Some("mailto:me@a.test"));
        for (nth, target) in [(0.0, &long[..]), (1.0, &long), (2.0, "mailto:me@a.test")] {
            fake.mouse(at(nth), at(nth));
            assert_eq!(fake.window.take_url_requests(), [target]);
            // A drag from there opens nothing.
            fake.mouse(at(nth), (300.0, 300.0));
            assert_eq!(fake.window.take_url_requests(), [""; 0]);
        }
        fake.mouse(at(3.0), at(3.0));
        assert_eq!(fake.window.take_url_requests(), [""; 0]);
        // The shell went to another computer: a file there does not open here, though there is one with this path.
        holds(&mut fake, rune::Mods::NONE);
        let Some(What::Terminal(terminal)) = fake.window.state.what(HERE.on(PaneId(1))) else {
            panic!("no terminal");
        };
        terminal.writes(
            "\x1b]7;file://far.test/\x1b\\\x1b[H\x1b[2J\x1b]8;;file:///\x1b\\files\x1b]8;;\x1b\\",
        );
        fake.frame();
        holds(&mut fake, key);
        fake.mouse(at(0.0), at(0.0));
        fake.frame();
        assert!(fake.has_text("This file is on far, and not on this computer."));
    }

    /// A click on a file of another computer. Its server says what it is, and only a document comes here as a copy.
    #[test]
    fn a_file_of_another_computer_opens_there_or_comes_here() {
        let holds = |fake: &mut Fake, held: rune::Mods| {
            fake.window.hooks.on_mods = Some(|s, held, tx| s.holds(held, tx));
            (fake.window).physical_input(rune::PhysicalInput::Modifiers(held));
            fake.frame();
        };
        let key = rune::Mods {
            ctrl: cfg!(not(target_os = "macos")),
            logo: cfg!(target_os = "macos"),
            ..rune::Mods::CMD
        };
        let tabs = vec![tab(10, &[1]), tab(20, &[3])];
        let mut fake = on_pc(vec![project(1, "bar", tabs)]);
        let Some(What::Terminal(terminal)) = fake.window.state.what(At(1).on(PaneId(1))) else {
            panic!("no terminal");
        };
        terminal.has_cells();
        terminal.writes("\x1b[Hsrc/main.rs:20:5");
        fake.frame();
        fake.frame();
        fake.other_called();
        holds(&mut fake, key);
        let at = (40.0, 72.0);
        let click = |fake: &mut Fake, result: Value| {
            fake.mouse(at, at);
            let mut args = None;
            while let Ok(want) = fake.other_wants.try_recv() {
                if let Want::Call {
                    command,
                    args: own,
                    done,
                    ..
                } = want
                    && command == "link.open"
                {
                    args = Some(Value::from(own));
                    let result = result.as_object().unwrap().clone();
                    done.send(Ok(result)).unwrap();
                }
            }
            fake.frame();
            fake.frame();
            args.expect("the server there is asked")
        };
        let is = |is: &str, file: &str| json!({ "is": is, "file": file });
        let args = click(&mut fake, is("other", "/shop/run"));
        assert_eq!(args["target"], "src/main.rs:20:5");
        assert_eq!((&args["from"], &args["ask"]), (&json!(1), &json!(true)));
        assert!(args["folders"].is_array(), "{args}");
        assert!(fake.has_text("This file is on pc, and not on this computer."));
        fake.other_called();
        assert_eq!(fake.fetches.len(), 0);
        for (kind, file, gets) in [
            ("image", "/shop/a.png", Gets::Image),
            ("other", "/shop/plan.pdf", Gets::Document),
        ] {
            click(&mut fake, is(kind, file));
            fake.other_called();
            let wanted = fake.fetches.pop().expect(file);
            assert_eq!((wanted.file, wanted.gets), (file.into(), gets));
        }
        // Nobody clicked: a command there gets no app of this computer to open something.
        let (asks, links) = mpsc::unbounded_channel();
        fake.window.state.machines[1].link.links = links;
        for (file, is, comes) in [
            ("/shop/plan.pdf", Some(LinkIs::Other), 0),
            ("/shop/plan.pdf", Some(LinkIs::Text), 0),
            ("/shop/plan.pdf", None, 0),
            // It says that it is a file, so it is none of the addresses that open.
            ("https://x/a.pdf", Some(LinkIs::Other), 0),
            ("/shop/a.png", Some(LinkIs::Image), 1),
        ] {
            asks.send((file.to_owned(), is)).unwrap();
            fake.frame();
            assert!(!fake.other_called().1.contains(&"link.open"));
            assert_eq!(fake.fetches.drain(..).len(), comes, "{is:?}");
        }
        // An image from there is large over the window.
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAC0lEQVR4nGP4DwUAI+UH+Yo0eLMAAAAASUVORK5CYII=";
        let png = BASE64_STANDARD.decode(png).unwrap();
        click(&mut fake, is("image", "/shop/a.png"));
        fake.other_called();
        let name = crate::image::keep_file(&png).unwrap();
        let done = fake.fetches.pop().unwrap().done;
        done.send(Ok(Got::Image(name))).unwrap();
        fake.frame();
        fake.frame();
        assert!(matches!(fake.window.state.hears, Hears::Gallery(_)));
        fake.window.state.close_gallery();
        fake.frame();
        // The editor with a text gets the keys, also in another tab.
        click(&mut fake, json!({ "pane": 3, "tab": 20 }));
        assert_eq!(fake.window.state.focus(), Some(At(1).on(PaneId(3))));
    }

    #[test]
    fn a_click_on_an_image_opens_it_and_a_drag_there_is_for_the_program() {
        let mut fake = Fake::new(1, pane(1));
        let one = HERE.on(PaneId(1));
        let Some(What::Terminal(terminal)) = fake.window.state.what(one) else {
            panic!("no terminal");
        };
        // The program has the mouse, and shows a red pixel over the whole pane.
        terminal.has_cells();
        terminal.writes(
            "\x1b[?1002h\x1b[?1006h\x1b[H\x1b_Ga=T,q=2,f=32,s=1,v=1,c=60,r=20;/wAA/w==\x1b\\",
        );
        fake.frame();
        fake.frame();
        fake.heard();
        let red = kea_term::Image {
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
        };
        let red = red.name().to_string();
        let says = |fake: &Fake| {
            let all = fake.window.elements().into_iter();
            let mut labels = all.filter(|one| !one.exiting).filter_map(|one| one.label);
            labels.find(|label| label.starts_with("Image"))
        };
        let at = (150.0, 150.0);
        fake.mouse(at, at);
        assert_eq!(fake.called(), [("image.list", json!({ "pane": 1 }))]);
        assert_eq!(says(&fake).as_deref(), Some("Image"));
        let beside =
            |n: u64, name: &str| json!({ "number": n, "image": name, "width": 1, "height": 1 });
        let all = [
            beside(1, &"1".repeat(32)),
            beside(2, &red),
            beside(3, &"3".repeat(32)),
        ];
        fake.did(json!({ "images": all }));
        assert_eq!(says(&fake).as_deref(), Some("Image 2 of 3"));
        // At the end, it stays there.
        for (key, shown) in [
            (rune::Key::Right, "Image 3 of 3"),
            (rune::Key::Right, "Image 3 of 3"),
            (rune::Key::Left, "Image 2 of 3"),
        ] {
            fake.system_key(key);
            assert_eq!(says(&fake).as_deref(), Some(shown));
        }
        fake.press("Previous image");
        assert_eq!(says(&fake).as_deref(), Some("Image 1 of 3"));
        fake.writes("ls");
        fake.types("ls");
        fake.system_key(rune::Key::Escape);
        assert_eq!(says(&fake), None);
        assert_eq!(fake.typed_into(), [0; 0], "the program heard nothing");
        // Beside the image, a click closes it too. Not the second half of a double click.
        fake.mouse(at, at);
        let corner = (10.0, 640.0);
        fake.mouse(corner, corner);
        assert!(says(&fake).is_some());
        fake.waits_for(choice::UNREAD);
        fake.mouse(corner, corner);
        assert_eq!(says(&fake), None);
        fake.types("a");
        assert_eq!(fake.typed_into(), [1]);

        fake.mouse(at, (300.0, 150.0));
        assert_eq!(says(&fake), None);
        let heard = fake.heard().remove(0).2;
        let events: Vec<_> = heard.split('\x1b').skip(1).collect();
        assert_eq!(events.len(), 3, "a press, a move, and a release: {heard:?}");
        assert!(events[0].starts_with("[<0;") && events[0].ends_with('M'));
        assert!(events[2].ends_with('m'));
    }

    #[test]
    fn shift_scrolls_a_terminal_back_as_fast_as_the_wheel_alone() {
        let mut fake = Fake::new(1, nested());
        fake.window.state.settings.now.scroll.sensitivity = 3.0;
        let goes = |shift, is_editor| {
            let mut event = WheelEvent::default();
            event.ticks = Some(1.0);
            event.mods.shift = shift;
            fake.window.state.scaled(&event, is_editor).ticks
        };
        assert_eq!(goes(true, false), goes(false, false));
        // In an editor it can be a mapping.
        assert_eq!(goes(true, true), Some(1.0));
    }

    #[test]
    fn a_click_gives_the_keys_to_its_pane_at_once() {
        let mut fake = Fake::new(1, nested());
        fake.types("a");
        assert_eq!(fake.typed_into(), [1]);
        // In the terminal of 4, and on the title of 2.
        for (at, pane) in [((900.0, 400.0), 4), ((700.0, 18.0), 2)] {
            fake.called();
            fake.mouse(at, at);
            assert_eq!(fake.called(), [("pane.focus", json!({ "pane": pane }))]);
            fake.types("b");
            assert_eq!(fake.typed_into(), [pane]);
            // The server sent this before it heard of the click.
            fake.shows(1, nested());
            fake.types("c");
            assert_eq!(fake.typed_into(), [pane]);
            fake.shows(pane, nested());
            fake.refuses();
            fake.types("d");
            assert_eq!(fake.typed_into(), [pane]);
        }
        // Again on the same one: there is nothing to say.
        fake.mouse((700.0, 100.0), (700.0, 100.0));
        assert_eq!(fake.called(), []);
        // Somebody else moves it, such as `kea pane focus`.
        fake.shows(3, nested());
        fake.types("e");
        assert_eq!(fake.typed_into(), [3]);
        // The server refuses: the keys go where it says.
        fake.mouse((100.0, 100.0), (100.0, 100.0));
        fake.refuses();
        fake.types("f");
        assert_eq!(fake.typed_into(), [3]);
    }

    #[test]
    fn the_page_with_the_settings_is_a_tab_that_no_server_hears_of() {
        let mut fake = Fake::new(1, pane(1));
        fake.window.verify_memos(rune::memo::MemoVerifyMode::STRICT);
        let shown = fake.window.state.shown;
        let act = |fake: &mut Fake, action| {
            fake.window
                .update(|s, tx| s.does(Did::Chose(Choice::Act(action)), tx));
            fake.frame();
        };
        fake.called();
        act(&mut fake, Action::Settings);
        assert_eq!(fake.window.state.focus(), None);
        // What one types there reaches no program.
        fake.writes("ls");
        fake.system_key(rune::Key::Enter);
        fake.frame();
        assert!(fake.window.state.panel().is_some());
        fake.window.state.close_panel();
        // Another tab leaves it open, and it comes back as it was.
        act(&mut fake, Action::NextTab);
        assert_eq!(fake.window.state.shown, shown);
        assert!(fake.window.state.page.is_some());
        act(&mut fake, Action::Settings);
        assert!(matches!(fake.window.state.shown, Shown::Page(..)));
        // The tab behind it goes meanwhile.
        fake.has(vec![project(1000, "shop", vec![tab(101, &[2])])]);
        fake.system_key(rune::Key::Escape);
        assert_eq!(fake.window.state.at(), Some(HERE.on(TabId(101))));
        assert!(fake.window.state.page.is_none());
        assert_eq!(fake.called(), []);
    }

    impl Fake {
        /// The first machine has these tasks: each with its number, its state, and since when.
        fn has_tasks(&mut self, tasks: &[(u64, Value, u64)]) {
            let task = |(id, state, since): &(u64, Value, u64)| {
                let mut task = json!({ "id": id, "project": 1000, "title": "t", "since": since });
                let state = state.as_object().unwrap().clone();
                task.as_object_mut().unwrap().extend(state);
                serde_json::from_value(task).unwrap()
            };
            let work = Work {
                tasks: tasks.iter().map(task).collect(),
                ..Work::clone(self.window.state.machines[0].server.now().unwrap())
            };
            self.server.send_replace(Server::Known(Arc::new(work)));
            self.frame();
        }

        fn sees(&self, says: &str) -> bool {
            self.window
                .state
                .tasks
                .as_ref()
                .unwrap()
                .text()
                .contains(says)
        }
    }

    /// The number of its load, and how many times its plugin kept something.
    fn has_view(fake: &mut Fake, load: u64, kept: u64) {
        let mut layout = pane(1);
        let Layout::Pane(own) = &mut layout else {
            unreachable!()
        };
        let plugin = "pulls".to_owned();
        own.content = Content::View(kea_client::View {
            plugin: plugin.clone(),
        });
        let tab = Tab {
            layout,
            ..tab(10, &[1])
        };
        let off = Vec::new();
        let work = Work {
            projects: vec![project(1, "shop", vec![tab])],
            views: vec![kea_client::PluginView {
                plugin,
                load,
                kept,
                memory: false,
                off,
                page: None,
                every: None,
                accounts: Vec::new(),
            }],
            ..Work::default()
        };
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.frame();
    }

    const PATCH: &str = "\
diff --git a/a.ts b/a.ts
--- a/a.ts
+++ b/a.ts
@@ -1,3 +1,3 @@
 one
-two
+2
 three
diff --git a/b.ts b/b.ts
new file mode 100644
--- /dev/null
+++ b/b.ts
@@ -0,0 +1,2 @@
+first
+second
";

    const REVIEW: &str = r#"import { Button, call, Diff, field, Field, setField, Text, Under } from "@kea/view";
let writes = null;
let shown = "";
let go = undefined;
export const render = (viewed) => <><Text>{shown}</Text><Button onPress={() => { go = { file: "b.ts", line: 2 }; }}>Go</Button>
<Diff unified from="patch" args={{ number: 12 }} at={go} viewed={viewed ?? []} onFile={(file) => { shown = file; }}
  onViewed={(one) => call("viewed", one)} onLines={(lines) => { writes = lines; }}>
  {writes && <Under file={writes.file} side={writes.side} line={writes.to}>
    <Field name="say" onEnter={() => { call("comment", { ...writes, say: field("say") }); setField("say", ""); writes = null; }} /></Under>}
</Diff></>;"#;

    /// What the view told its plugin with the last press.
    fn pressed(fake: &mut Fake) -> Option<(String, Value)> {
        let mut called = fake.called().into_iter();
        let press = called.rfind(|(name, _)| *name == "plugin.press")?;
        let args = serde_json::from_str(press.1["args"].as_str()?).unwrap();
        Some((press.1["command"].as_str()?.to_owned(), args))
    }

    /// The patch is the answer of a command, and all that one does in it reaches the plugin by the keys alone.
    #[test]
    fn a_view_shows_a_patch_and_hears_which_lines_somebody_chose() {
        let mut fake = Fake::new(1, pane(1));
        has_view(&mut fake, 7, 0);
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": REVIEW}));
        fake.frame();
        let called = fake.called();
        let asked = called.iter().find(|(name, _)| *name == "plugin.answer");
        let expected = json!({"pane": 1, "command": "patch", "args": "{\"number\":12}"});
        assert_eq!(asked.unwrap().1, expected);
        fake.did(json!({ "text": PATCH }));
        fake.frame();
        fake.frame();
        assert_eq!(
            words_of(&mut fake),
            "a.ts\n[Go]\n[diff: the answer of patch {\"number\":12}]"
        );

        // From "one" down to "2": the line that is gone, and the new one.
        fake.presses("jjJ");
        fake.gets(rune::Key::Enter, false);
        fake.frame();
        // The field below it has the keys now.
        assert!(matches!(fake.window.state.hears, Hears::Field(..)));
        fake.writes("Why?");
        fake.system_key(rune::Key::Enter);
        let lines = json!({"file": "a.ts", "side": "new", "from": 2, "to": 2, "fromSide": "old", "say": "Why?"});
        assert_eq!(pressed(&mut fake), Some(("comment".to_owned(), lines)));

        // The field is gone, and the keys move in the lines again.
        fake.frame();
        fake.presses("j");
        let cursor = fake.window.state.diff(in_pane(HERE.on(PaneId(1)))).cursor();
        assert_eq!(cursor.unwrap().at, LineRef::new(Side::New, 3));

        // Tab goes to what stands around it, and to a line from there.
        fake.gets(rune::Key::Tab, false);
        fake.gets(rune::Key::Enter, false);
        fake.frame();
        fake.gets(rune::Key::Enter, false);
        fake.frame();
        fake.writes("!");
        fake.system_key(rune::Key::Enter);
        let lines = json!({"file": "b.ts", "side": "new", "from": 2, "to": 2, "say": "!"});
        assert_eq!(pressed(&mut fake), Some(("comment".to_owned(), lines)));

        // A file that somebody read is folded.
        fake.frame();
        fake.presses("jv");
        fake.frame();
        let one = json!({"file": "b.ts", "viewed": true});
        assert_eq!(pressed(&mut fake), Some(("viewed".to_owned(), one)));
        assert_eq!(drawn(&fake, "added line 1: first").len(), 1);
        has_view(&mut fake, 7, 1);
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 1, "state": "[\"b.ts\"]"}));
        fake.frame();
        fake.frame();
        assert_eq!(drawn(&fake, "added line 1: first"), []);

        // The same with the mouse: the button comes at the line below it.
        let [x, y, w, h] = drawn(&fake, "removed line 2: two")[0].0;
        fake.window.pointer_move(x + w / 2.0, y + h / 2.0);
        fake.frame();
        // Each line has one, and one sees only this.
        let mut all = drawn(&fake, "Comment on this line").into_iter();
        let ([x, y, w, h], _) = all.find(|(at, _)| (y..y + h).contains(&at[1])).unwrap();
        let at = (x + w / 2.0 - SIDE, y + h / 2.0);
        fake.mouse(at, at);
        assert!(matches!(fake.window.state.hears, Hears::Field(..)));
        fake.system_key(rune::Key::Enter);
        let (_, says) = pressed(&mut fake).unwrap();
        assert_eq!(
            (&says["file"], &says["side"], &says["from"]),
            (&json!("a.ts"), &json!("old"), &json!(2))
        );
    }

    /// Else a comment goes out as a reply, and letters do what the keys of the diff do.
    #[test]
    fn a_field_below_a_line_gets_the_keys_only_when_it_is_the_new_one_and_keeps_them() {
        let code = r#"import { Diff, Field, Under } from "@kea/view";
let writes = null;
export const render = () => <Diff unified from="patch" onLines={(lines) => { writes = lines; }}>
  <Under file="a.ts" line={1}><Field name="reply" /></Under>
  {writes && <Under file={writes.file} side={writes.side} line={writes.to}><Field name="say" /></Under>}</Diff>;"#;
        let mut fake = Fake::new(1, pane(1));
        has_view(&mut fake, 7, 0);
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": code}));
        fake.frame();
        fake.did(json!({ "text": PATCH }));
        fake.frame();
        fake.frame();
        let writes_in = |fake: &Fake| match &fake.window.state.hears {
            Hears::Field(_, name) => name.clone(),
            _ => String::new(),
        };
        fake.presses("n");
        fake.gets(rune::Key::Enter, false);
        fake.frame();
        assert_eq!(writes_in(&fake), "say");

        fake.writes("One");
        fake.press("view-0-1-typed");
        assert_eq!(writes_in(&fake), "say");
        // Beside it, the keys go back to the lines.
        let [x, y, w, h] = drawn(&fake, "removed line 2: two")[0].0;
        let at = (x + w / 2.0 - SIDE, y + h / 2.0);
        fake.mouse(at, at);
        assert_eq!(writes_in(&fake), "");
    }

    #[test]
    fn a_page_shows_a_patch_and_escape_first_goes_back_in_it() {
        let mut fake = Fake::new(1, pane(1));
        let work = work_of(&fake.server);
        fake.server
            .send_replace(with_page(work, "Pull requests", 7));
        fake.frame();
        turns_page(&mut fake);
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": REVIEW}));
        fake.frame();
        let called = fake.called();
        let asked = called.iter().find(|(name, _)| *name == "plugin.answer");
        let expected = json!({"plugin": "pulls", "command": "patch", "args": "{\"number\":12}"});
        assert_eq!(asked.unwrap().1, expected);
        fake.did(json!({ "text": PATCH }));
        fake.frame();
        fake.frame();
        assert_eq!(drawn(&fake, "removed line 2: two").len(), 1);

        // A jump takes the cursor along, also the first one, and the one after a comment.
        let place = fake.window.state.focused_view().unwrap();
        fake.presses("n");
        let first = fake.window.state.diff(place).cursor().unwrap();
        assert_eq!((first.file, first.at), (0, LineRef::new(Side::New, 1)));
        fake.gets(rune::Key::Enter, false);
        fake.frame();
        fake.writes("Why?");
        fake.system_key(rune::Key::Enter);
        fake.frame();
        fake.presses("]");
        assert_eq!(fake.window.state.diff(place).cursor().unwrap().file, 1);

        fake.presses("J");
        fake.system_key(rune::Key::Escape);
        assert!(matches!(fake.window.state.shown, Shown::Page(..)));
        fake.system_key(rune::Key::Escape);
        assert!(matches!(fake.window.state.shown, Shown::Tab(_)));
    }

    #[test]
    fn a_diff_has_its_keys_beside_those_of_a_head_and_a_card() {
        let code = r#"import { Button, call, Card, Diff, Head, Key, Text, TextArea } from "@kea/view";
let did = "";
export const render = () => <>
<Head onBack={() => { did += "<"; }}><Text>Top</Text><Button shortcut="r" opens="review">Review</Button></Head>
<Key name="v" onPress={() => { did += "v"; }} /><Key name="w" onPress={() => { did += "w"; }} />
<Text>did {did}</Text><Button onPress={() => { did += "b"; }}>Beside</Button>
<Diff unified from="patch" onViewed={(one) => call("viewed", one)} />
<Card name="review"><Text>Your review</Text><TextArea name="words" autoFocus onSubmit={() => { did += "s"; }} /></Card></>;"#;
        let mut fake = Fake::new(1, pane(1));
        let work = work_of(&fake.server);
        fake.server
            .send_replace(with_page(work, "Pull requests", 7));
        fake.frame();
        turns_page(&mut fake);
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": code}));
        fake.frame();
        fake.did(json!({ "text": PATCH }));
        fake.frame();
        fake.frame();
        let cursor = |fake: &Fake| {
            let view = fake.window.state.focused_view().unwrap();
            fake.window.state.diff(view).cursor().map(|line| line.at)
        };
        // A key of the diff goes before the same one of the plugin.
        fake.presses("jv");
        fake.frame();
        let one = json!({"file": "a.ts", "viewed": true});
        assert_eq!(pressed(&mut fake), Some(("viewed".to_owned(), one)));
        fake.presses("jw");
        let at = cursor(&fake);
        assert!(at.is_some());

        // In the card, no key is one of the diff.
        fake.presses("r");
        fake.frame();
        assert!(matches!(fake.window.state.hears, Hears::Field(..)));
        fake.writes("jv");
        fake.system_key(rune::Key::Enter);
        fake.writes("]");
        fake.frame();
        assert!(words_of(&mut fake).contains("Open: review\nYour review\nwords: [jv\n]]"));
        assert_eq!(cursor(&fake), at);
        fake.system_key(rune::Key::Escape);
        assert!(matches!(fake.window.state.hears, Hears::Leader(_)));

        // Tab goes to what is around the diff. Escape goes back to the lines, and only then to where the head says.
        fake.gets(rune::Key::Tab, false);
        fake.gets(rune::Key::Enter, false);
        fake.system_key(rune::Key::Escape);
        fake.system_key(rune::Key::Escape);
        fake.frame();
        let says = words_of(&mut fake);
        assert!(says.contains("did wb<\n"), "{says}");
        assert!(matches!(fake.window.state.shown, Shown::Page(..)));
    }

    #[test]
    fn a_view_says_why_there_is_no_patch() {
        let mut fake = Fake::new(1, pane(1));
        has_view(&mut fake, 7, 0);
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": REVIEW}));
        fake.frame();
        fake.refuses();
        fake.frame();
        let says = words_of(&mut fake);
        assert!(says.contains("The diff: "), "{says}");
    }

    /// What the window told the server last of the view.
    fn told_words(fake: &mut Fake) -> Option<Value> {
        let called = fake.called();
        let mut shows = called
            .into_iter()
            .filter(|(name, _)| *name == "plugin.shows");
        shows.next_back().map(|(_, args)| args)
    }

    /// The press ends the writing, and the box that it takes is still the same one.
    #[test]
    fn a_drag_in_a_view_begins_also_while_somebody_writes() {
        let mut fake = Fake::new(1, pane(1));
        has_view(&mut fake, 7, 0);
        let code = r##"import { Field } from "@kea/view";
let went = 0;
export const render = () => <><box fill="#ff0000" w={300} h={200} onDrag={(drag) => { went = drag.dx; }}><text>{went}</text></box>
<Field name="find" /></>;"##;
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": code}));
        fake.frame();
        let area = fake.window.state.area().unwrap().0;
        let from = (50.0, area.y + 100.0);
        let to = (from.0 + 60.0, from.1);
        // The first one shows where the keys are.
        fake.gets(rune::Key::Enter, false);
        assert!(matches!(fake.window.state.hears, Hears::Leader(_)));
        fake.gets(rune::Key::Enter, false);
        fake.writes("a");
        fake.frame();
        assert!(matches!(fake.window.state.hears, Hears::Field(..)));
        fake.mouse(from, to);
        assert!(!matches!(fake.window.state.hears, Hears::Field(..)));
        assert_eq!(told_words(&mut fake).unwrap()["words"], "60\nfind: [a]");
    }

    /// What somebody writes in a view is not a key of the view, and it stays over a load.
    #[test]
    fn a_field_in_a_view_has_the_keys_until_escape() {
        let mut fake = Fake::new(1, pane(1));
        has_view(&mut fake, 7, 0);
        let code = r#"import { call, Field, field, Item, List, setField, Text } from "@kea/view";
export const render = () => <><Field name="find" onEnter={() => { call("add", { what: field("find") }); setField("find", ""); }} />
<List><Item key="a"><Text>Ada {field("find")}</Text></Item><Item key="b"><Text>Bo</Text></Item></List></>;"#;
        let gives = |load: u64| json!({"plugin": "pulls", "load": load, "kept": 0, "state": "null", "code": code});
        fake.did(gives(7));
        fake.frame();
        fake.presses("k");
        fake.gets(rune::Key::Enter, false);
        // The key that opened it is still down.
        fake.gets(rune::Key::Enter, true);
        fake.writes("jk");
        fake.frame();
        assert_eq!(
            told_words(&mut fake).unwrap()["words"],
            "find: [jk]\nAda jk\nBo"
        );
        assert_eq!(fake.window.state.views[0].spot(), 0);

        has_view(&mut fake, 8, 0);
        fake.did(gives(8));
        fake.frame();
        fake.writes("l");
        fake.frame();
        assert_eq!(
            told_words(&mut fake).unwrap()["words"],
            "find: [jkl]\nAda jkl\nBo"
        );
        fake.system_key(rune::Key::Enter);
        let called = fake.called();
        let pressed = called.iter().find(|(name, _)| *name == "plugin.press");
        assert_eq!(pressed.unwrap().1["args"], "{\"what\":\"jkl\"}");
        fake.writes("m");
        fake.frame();
        assert_eq!(
            told_words(&mut fake).unwrap()["words"],
            "find: [m]\nAda m\nBo"
        );

        fake.system_key(rune::Key::Escape);
        fake.presses("j");
        assert_eq!(fake.window.state.views[0].spot(), 1);
        assert!(matches!(fake.window.state.hears, Hears::Leader(_)));
    }

    #[test]
    fn a_text_area_in_a_view_takes_lines_and_submits_them_all() {
        let mut fake = Fake::new(1, pane(1));
        has_view(&mut fake, 7, 0);
        let code = r##"import { call, field, Markdown, TextArea } from "@kea/view";
let open = false;
export const save = () => ({ open });
export const restore = (old) => { open = old.open; };
export const render = () => <><box w={300} h={20} onPress={() => { open = true; }} />
{open && <TextArea name="review" autoFocus onSubmit={() => call("send", { text: field("review") })} />}
<Markdown>{"# Head\n\n- [x] done"}</Markdown></>;"##;
        let gives = |load: u64| json!({"plugin": "pulls", "load": load, "kept": 0, "state": "null", "code": code});
        fake.did(gives(7));
        fake.frame();
        fake.presses("k");
        fake.gets(rune::Key::Enter, false);
        // The press opened it, and it has the keys by itself.
        fake.frame();
        fake.writes("a");
        fake.system_key(rune::Key::Enter);
        fake.writes("b");
        fake.frame();
        let words = "review: [a\nb]\n# Head\n\n- [x] done";
        assert_eq!(told_words(&mut fake).unwrap()["words"], words);

        // A new version of the view takes nothing of it away.
        has_view(&mut fake, 8, 0);
        fake.did(gives(8));
        fake.frame();
        fake.writes("c");
        fake.window.key(KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods {
                cmd: true,
                ..rune::Mods::NONE
            },
        });
        fake.frame();
        let called = fake.called();
        let pressed = called.iter().find(|(name, _)| *name == "plugin.press");
        assert_eq!(pressed.unwrap().1["args"], "{\"text\":\"a\\nbc\"}");
    }

    #[test]
    fn a_text_that_did_not_go_out_is_in_its_field_again() {
        let code = r##"import { call, field, setField, TextArea } from "@kea/view";
const send = () => { call("send", { text: field("say") }); setField("say", ""); };
export const render = () => <TextArea name="say" autoFocus onSubmit={send} />;"##;
        let mut fake = shows_view(code, "null");
        let submits = |fake: &mut Fake| {
            fake.window.key(KeyEvent {
                key: rune::Key::Enter,
                mods: rune::Mods {
                    cmd: true,
                    ..rune::Mods::NONE
                },
            });
            fake.frame();
        };
        let has = |fake: &mut Fake, words: &str| {
            let told = told_words(fake).unwrap();
            let said = told["words"].as_str().unwrap().to_owned();
            assert_eq!(said.lines().next(), Some(words));
        };
        fake.writes("One");
        submits(&mut fake);
        has(&mut fake, "say: []");
        fake.refuses();
        has(&mut fake, "say: [One]");
        // What somebody wrote meanwhile stays.
        submits(&mut fake);
        fake.writes("Two");
        fake.refuses();
        has(&mut fake, "say: [Two]");
    }

    /// Only a press does it, and the mouse over a part is none. Nothing hidden goes with it.
    #[test]
    fn a_press_in_a_view_puts_a_text_into_the_clipboard() {
        let code = r##"import { copy } from "@kea/view";
export const render = () => <box w={200} h={40} onPress={() => copy("git switch\u202e tax\x1b")} onHover={() => copy("no")}><text>Copy</text></box>;"##;
        let mut fake = shows_view(code, "null");
        let copied = |fake: &mut Fake| {
            fake.frame();
            let copy = fake.window.take_copy_request();
            copy.map(|copy| copy.content().text().to_owned())
        };
        let place = |fake: &Fake| {
            let all = fake.window.elements();
            let own = all.iter().find(|one| one.text.as_deref() == Some("Copy"));
            let [x, y, ..] = own.unwrap().rect;
            (x + 2.0 - SIDE, y + 2.0)
        };
        let (x, y) = place(&fake);
        fake.window.pointer_move(SIDE + x, y);
        assert_eq!(copied(&mut fake), None);
        let at = place(&fake);
        fake.mouse(at, at);
        assert_eq!(copied(&mut fake).as_deref(), Some("git switch tax"));
        assert_eq!(copied(&mut fake), None);
        let all = fake.window.elements();
        assert!(all.iter().any(|one| one.text.as_deref() == Some("Copied")));
    }

    const PULLS: &str = r#"import { Button, call, Item, List, Row, Section, Space, Text } from "@kea/view";
let open = false;
export const save = () => ({ open });
export const restore = (old) => { open = old.open; };
export const render = (state) => <>
  <Row><Text>VERSION</Text><Space /><Button onPress={() => { open = true; }}>Open</Button></Row>
  {open && <List>{state.map((n) => <Item key={n} onPress={() => call("show", { n })}><Text>Pull {n}</Text></Item>)}</List>}
</>;"#;

    #[test]
    fn a_view_hears_keys_and_keeps_what_it_remembers_over_a_load() {
        let mut fake = Fake::new(1, pane(1));
        has_view(&mut fake, 7, 0);
        let code = |version: &str| PULLS.replace("VERSION", version);
        let gives = |load: u64, kept: u64, code: Option<String>, state: &str| json!({"plugin": "pulls", "load": load, "kept": kept, "state": state, "code": code});
        fake.did(gives(7, 0, Some(code("one")), "[4, 5]"));
        fake.frame();
        assert_eq!(told_words(&mut fake).unwrap()["words"], "one  [Open]");
        let enter = rune::Key::Enter;
        fake.presses("k");
        fake.gets(enter.clone(), false);
        let opened = "one  [Open]\nPull 4\nPull 5";
        assert_eq!(told_words(&mut fake).unwrap()["words"], opened);

        // A new version has what the one before remembered, and a new state comes without the code.
        has_view(&mut fake, 8, 0);
        fake.did(gives(8, 0, Some(code("two")), "[4, 5]"));
        fake.frame();
        assert_eq!(
            told_words(&mut fake).unwrap()["words"],
            opened.replace("one", "two")
        );
        fake.presses("jj");
        has_view(&mut fake, 8, 1);
        let asked = fake.called();
        let asked = asked
            .iter()
            .find(|(name, _)| *name == "plugin.view")
            .unwrap();
        assert_eq!(asked.1["has"], 8);
        fake.did(gives(8, 1, None, "[3, 4, 5]"));
        fake.frame();
        told_words(&mut fake);
        // The keys were on number 5, which is a row further down now.
        fake.gets(enter, false);
        let called = fake.called();
        let pressed = called.iter().find(|(name, _)| *name == "plugin.press");
        let expected = json!({"pane": 1, "command": "show", "args": "{\"n\":5}"});
        assert_eq!(pressed.unwrap().1, expected);

        // A broken one says so, and the pane goes on with the one before.
        has_view(&mut fake, 9, 1);
        fake.did(gives(
            9,
            1,
            Some("export const render = () => <div />;".to_owned()),
            "[]",
        ));
        fake.frame();
        let wrong = told_words(&mut fake).unwrap()["wrong"].to_string();
        assert!(wrong.contains("view.tsx:1:"), "{wrong}");
        let all = fake.window.elements();
        assert!(all.iter().any(|one| one.text.as_deref() == Some("Pull 5")));

        // The next state goes to the newest code again, not to the one that the pane still shows.
        has_view(&mut fake, 9, 2);
        fake.did(gives(9, 2, None, "[6]"));
        fake.frame();
        assert!(told_words(&mut fake).unwrap().get("wrong").is_some());

        // Nothing asks and nothing is told while nothing changes.
        fake.called();
        fake.waits_for(2.0);
        assert!(fake.called().is_empty());
    }

    #[test]
    fn a_stuck_view_keeps_its_picture_until_new_state() {
        let code = r#"import { Button } from "@kea/view";
export const render = (state) => <Button onPress={() => /^(a+)+$/.test("a".repeat(40) + "b")}>{state}</Button>;"#;
        let mut stuck = shows_view(code, "1");
        let press = |fake: &mut Fake| {
            fake.window.update(|s, tx| {
                let pane = s.views[0].id;
                s.view_event(pane, 0, Value::Null, true, tx);
            });
        };
        press(&mut stuck);
        // No frame has taken the answer yet. A view beside it starts and draws all the same.
        let mut other = shows_view(code, "2");
        assert_eq!(told_words(&mut other).unwrap()["words"], "[2]");
        stuck.frame();
        let why = told_words(&mut stuck).unwrap()["wrong"].to_string();
        assert!(why.contains("did not answer in"), "{why}");
        let all = stuck.window.elements();
        assert!(all.iter().any(|one| one.text.as_deref() == Some("1")));
        // Nothing starts it again for the same state.
        press(&mut stuck);
        assert!(!stuck.window.state.views[0].busy());
        gives_view(&mut stuck, 7, 1, None, "3");
        let says = told_words(&mut stuck).unwrap()["words"].to_string();
        assert!(says.starts_with("\"[3]"), "{says}");
    }

    #[test]
    fn a_view_that_hangs_at_each_draw_stops_starting() {
        let code = r#"export const render = (state) => {
  if (state > 1) /^(a+)+$/.test("a".repeat(40) + "b");
  return <text>{state}</text>;
};"#;
        let mut fake = shows_view(code, "1");
        for kept in 1..=3 {
            gives_view(&mut fake, 7, kept, None, "2");
        }
        // The fourth state starts nothing, also one that would draw.
        gives_view(&mut fake, 7, 4, None, "0");
        assert!(!fake.window.state.views[0].busy());
        let notice = fake.window.state.views[0].notice().unwrap();
        assert!(notice.contains("did not answer in"), "{notice}");
        gives_view(&mut fake, 8, 0, Some(code), "0");
        assert_eq!(told_words(&mut fake).unwrap()["words"], "0");
    }

    /// What the mouse and keys do in a view, before it can answer.
    fn happens(fake: &mut Fake, events: impl IntoIterator<Item = Value>) {
        fake.window.update(|s, tx| {
            let pane = s.views[0].id;
            for arg in events {
                s.view_event(pane, 0, arg, true, tx);
            }
        });
    }

    fn words_of(fake: &mut Fake) -> String {
        let said = told_words(fake).unwrap();
        said["words"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_drag_keeps_its_end_and_a_person_hears_of_presses_that_were_not_taken() {
        let code = r#"let n = 0, last = "";
export const render = () => <box h={50} onDrag={(d) => { n++; last = d?.phase + d?.dx; }}><text>{n} {last}</text></box>;"#;
        let mut fake = shows_view(code, "1");
        let at = |phase: &str, dx: u32| json!({ "phase": phase, "dx": dx });
        let moves = (1..100).map(|dx| at("move", dx));
        let drag = [at("down", 0)].into_iter().chain(moves);
        happens(&mut fake, drag.chain([at("up", 200)]));
        fake.frame();
        assert_eq!(words_of(&mut fake), "3 up200");

        happens(&mut fake, (0..60).map(|_| at("down", 0)));
        fake.frame();
        let says = words_of(&mut fake);
        assert!(
            says.starts_with("34 down0\n") && says.contains("too busy"),
            "{says}"
        );
        assert!(
            fake.window.state.views[0]
                .notice()
                .unwrap()
                .contains("too busy")
        );
    }

    #[test]
    fn a_press_reads_what_the_press_before_it_wrote_in_a_field() {
        let code = r#"import { Field, field, setField } from "@kea/view";
export const render = () => <box h={50} onPress={() => setField("n", field("n") + "x")}><Field name="n" /></box>;"#;
        let mut fake = shows_view(code, "1");
        happens(&mut fake, [Value::Null, Value::Null]);
        fake.frame();
        assert_eq!(words_of(&mut fake), "[n: [xx]]");
    }

    #[test]
    fn a_press_on_the_picture_of_a_program_that_is_gone_leaves_the_error() {
        let code = r#"export const render = (state) => {
  if (state === 2) /^(a+)+$/.test("a".repeat(40) + "b");
  if (state === 3) throw new Error("REAL ERROR");
  return <box h={50} onPress={() => {}}><text>{state}</text></box>;
};"#;
        let mut fake = shows_view(code, "1");
        gives_view(&mut fake, 7, 1, None, "2");
        gives_view(&mut fake, 7, 2, None, "3");
        happens(&mut fake, [Value::Null]);
        fake.frame();
        let notice = fake.window.state.views[0].notice().unwrap();
        assert!(notice.contains("REAL ERROR"), "{notice}");
    }

    const COUNTS: &str = r#"let n = 0;
export const save = () => n;
export const restore = (old) => { n = old; };
export const render = () => <box h={50} onPress={() => { n++; }}><text>NAME {n}</text></box>;"#;

    #[test]
    fn a_new_version_that_hangs_leaves_the_old_one_its_memory() {
        let mut fake = shows_view(&COUNTS.replace("NAME", "one"), "1");
        happens(&mut fake, [Value::Null]);
        fake.frame();
        let hangs =
            r#"/^(a+)+$/.test("a".repeat(40) + "b"); export const render = () => <text />;"#;
        gives_view(&mut fake, 8, 0, Some(hangs), "1");
        let notice = fake.window.state.views[0].notice().unwrap();
        assert!(notice.contains("did not answer"), "{notice}");
        gives_view(&mut fake, 9, 0, Some(&COUNTS.replace("NAME", "three")), "1");
        assert_eq!(words_of(&mut fake), "[three 1]");
    }

    #[test]
    fn a_press_while_a_new_version_comes_is_not_forgotten() {
        let mut fake = shows_view(&COUNTS.replace("NAME", "one"), "1");
        has_view(&mut fake, 8, 0);
        fake.called();
        let new = json!({"plugin": "pulls", "load": 8, "kept": 0, "state": "1", "code": COUNTS.replace("NAME", "two")});
        let Value::Object(new) = new else {
            unreachable!()
        };
        fake.waits.pop().unwrap().send(Ok(new)).unwrap();
        // The window has the new code, and the press comes before the new version drew.
        let now = fake.now;
        fake.window.update(|s, tx| {
            s.take_views(now, tx);
        });
        happens(&mut fake, [Value::Null]);
        fake.frame();
        assert_eq!(words_of(&mut fake), "[two 1]");
    }

    /// A pane with this view, which drew this state.
    fn shows_view(code: &str, state: &str) -> Fake {
        let mut fake = Fake::new(1, pane(1));
        // As in a real window: only what an input changed moves by itself.
        fake.window.core_mut().enable_motion_needs_cause();
        has_view(&mut fake, 7, 0);
        gives_view(&mut fake, 7, 0, Some(code), state);
        fake
    }

    fn gives_view(fake: &mut Fake, load: u64, kept: u64, code: Option<&str>, state: &str) {
        has_view(fake, load, kept);
        fake.did(
            json!({"plugin": "pulls", "load": load, "kept": kept, "state": state, "code": code}),
        );
        fake.frame();
    }

    /// The place, and how much of it one sees, of all with this name.
    fn drawn(fake: &Fake, label: &str) -> Vec<([f32; 4], f32)> {
        let all = fake.window.elements().into_iter();
        let own = all.filter(|one| one.label.as_deref() == Some(label));
        own.map(|one| (one.rect, one.opacity)).collect()
    }

    /// It can be private there, so of another computer the window does not even ask for it.
    #[test]
    fn a_view_gets_what_its_plugin_keeps_in_memory_only_on_its_own_computer() {
        let mut fake = Fake::two();
        has_view(&mut fake, 7, 0);
        let mut work = work_of(&fake.server);
        (work.views[0].kept, work.views[0].memory) = (1, true);
        fake.called();
        fake.server
            .send_replace(Server::Known(Arc::new(work.clone())));
        fake.frame();
        // The first question is still open.
        let code = "export const render = (state, memory) => <text>{state} {memory}</text>;";
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "1", "code": code}));
        fake.frame();
        let called = fake.called();
        let asks = called.iter().rfind(|(name, _)| *name == "plugin.view");
        let expected = json!({"pane": 1, "has": 7, "memory": true});
        assert_eq!(asks.unwrap().1, expected);
        let given = json!({"plugin": "pulls", "load": 7, "kept": 1, "state": "1", "memory": "2"});
        fake.did(given);
        fake.frame();
        assert_eq!(words_of(&mut fake), "1 2");

        fake.other_is(Server::Known(Arc::new(work)));
        fake.window
            .update(|s, tx| s.click(At(1).on(TabId(10)), None, tx));
        fake.frame();
        let mut asked = Vec::new();
        while let Ok(want) = fake.other_wants.try_recv() {
            if let Want::Call { command, args, .. } = want
                && command == "plugin.view"
            {
                asked.push(Value::from(args));
            }
        }
        assert_eq!(asked, [json!({"pane": 1})]);
    }

    /// A server whose plugin has a page.
    fn with_page(work: Work, title: &str, load: u64) -> Server {
        let page = kea_client::PluginPage {
            title: title.to_owned(),
            icon: "pull-request".to_owned(),
        };
        let view = kea_client::PluginView {
            plugin: "pulls".to_owned(),
            load,
            kept: 0,
            memory: false,
            off: Vec::new(),
            page: Some(page),
            every: None,
            accounts: Vec::new(),
        };
        Server::Known(Arc::new(Work {
            views: vec![view],
            ..work
        }))
    }

    fn work_of(server: &watch::Sender<Server>) -> Work {
        Work::clone(server.borrow().now().unwrap())
    }

    #[test]
    fn a_view_is_kept_fresh_only_while_somebody_looks_at_it() {
        let mut fake = Fake::new(1, pane(1));
        let mut work = with_page(work_of(&fake.server), "Pull requests", 7);
        if let Server::Known(work) = &mut work {
            Arc::make_mut(work).views[0].every = Some(60);
        }
        fake.server.send_replace(work);
        let asks = |fake: &mut Fake, later: f64| {
            fake.now += later;
            fake.frame();
            let called = fake.called().into_iter();
            let asks: Vec<_> = called.filter(|(name, _)| *name == "plugin.fresh").collect();
            asks.into_iter().map(|(_, args)| args).collect::<Vec<_>>()
        };
        assert!(asks(&mut fake, 100.0).is_empty());
        turns_page(&mut fake);
        assert_eq!(asks(&mut fake, 0.0), [json!({"plugin": "pulls"})]);
        assert!(asks(&mut fake, 59.0).is_empty());
        assert_eq!(asks(&mut fake, 1.0).len(), 1);
        turns_page(&mut fake);
        assert!(asks(&mut fake, 100.0).is_empty());
        // What it has is old by now.
        turns_page(&mut fake);
        assert_eq!(asks(&mut fake, 0.0).len(), 1);
    }

    /// The names over the icons in the foot of the sidebar, without those of Kea itself.
    fn page_icons(fake: &Fake) -> Vec<String> {
        let all = fake.window.elements().into_iter();
        let own =
            all.filter(|one| (one.key.as_deref()).is_some_and(|key| key.starts_with("page-of-")));
        own.filter_map(|one| one.label).collect()
    }

    fn turns_page(fake: &mut Fake) {
        let called = kea_client::Calls::Command("plugin.page name=pulls".to_owned());
        let call = Call::read(&called).unwrap();
        fake.window
            .update(|s, tx| s.does(Did::Chose(Choice::of(call)), tx));
        fake.frame();
    }

    #[test]
    fn the_page_of_a_plugin_goes_on_while_it_is_closed_and_has_its_fields_and_presses() {
        let mut fake = Fake::new(1, pane(1));
        let work = work_of(&fake.server);
        fake.server
            .send_replace(with_page(work, "Pull requests", 7));
        fake.frame();
        assert_eq!(page_icons(&fake), ["Pull requests"]);
        // Nothing runs before somebody opens it.
        let asks = |fake: &mut Fake| {
            let called = fake.called().into_iter();
            called.filter(|(name, _)| *name == "plugin.view").count()
        };
        assert_eq!(asks(&mut fake), 0);
        turns_page(&mut fake);
        let code = r#"import { Button, call, Field, field } from "@kea/view";
let n = 0;
export const render = () => <><Button onPress={() => { n++; call("add", { n }); }}>Add {n}</Button><Field name="find" /></>;"#;
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": code}));
        fake.frame();
        let says = told_words(&mut fake).unwrap();
        assert_eq!((&says["plugin"], says.get("pane")), (&json!("pulls"), None));

        let enter = rune::Key::Enter;
        fake.gets(enter.clone(), false);
        fake.gets(enter.clone(), false);
        fake.frame();
        let called = fake.called();
        let press = called.iter().find(|(name, _)| *name == "plugin.press");
        let expected = json!({"plugin": "pulls", "command": "add", "args": "{\"n\":1}"});
        assert_eq!(press.unwrap().1, expected);

        // In a field, 'q' is a letter, and Escape only leaves the field.
        fake.presses("j");
        fake.gets(enter, false);
        fake.writes("q");
        fake.frame();
        assert_eq!(words_of(&mut fake), "[Add 1]\nfind: [q]");
        fake.system_key(rune::Key::Escape);
        assert!(matches!(fake.window.state.shown, Shown::Page(..)));
        fake.system_key(rune::Key::Escape);
        assert!(matches!(fake.window.state.shown, Shown::Tab(_)));

        // It is as it was, with no new question to the server.
        fake.called();
        turns_page(&mut fake);
        assert_eq!(asks(&mut fake), 0);
        assert!(fake.has_text("Add 1"));
        turns_page(&mut fake);
        assert!(matches!(fake.window.state.shown, Shown::Tab(_)));
    }

    const FLOATS: &str = r#"import { Button, call, Card, close, Field, field, Head, Item, Key, Menu, Text } from "@kea/view";
const on = new Set(["shop"]);
let did = "";
const turn = (name) => { if (!on.delete(name)) on.add(name); };
export const render = () => <>
<Head onBack={() => { did += "<"; }}><Text>Top</Text><Button shortcut="r" opens="review">Review</Button></Head>
<Head scrolled><Text>Further down</Text></Head>
<Button shortcut="o" opens="repos">Repositories</Button>
<Item shortcut="n" onPress={() => { did += "n"; }}><Text>Row</Text></Item>
<Key name="v" onPress={() => { did += "v"; }} />
<box w={50} h={3000} />
<Item key="end"><Text>did {did}</Text></Item>
<Menu name="repos" filter="Find" many>{["shop", "guide", "books"].map((name) => <Item key={name} ticked={on.has(name)} onPress={() => turn(name)}><Text>{name}</Text></Item>)}</Menu>
<Card name="review"><Field name="words" /><Button onPress={() => { call("review", { text: field("words") }); close(); }}>Submit</Button></Card></>;"#;

    #[test]
    fn a_menu_and_a_card_of_a_view_take_the_keys_and_give_them_back() {
        let mut fake = shows_view(FLOATS, "1");
        // As in a real window, which hears a key before a field does.
        fake.window.hooks.on_key_capture = Some(on_key);
        let closed = "Top  [Review]\n[Repositories]\nRow\ndid ";
        assert_eq!(words_of(&mut fake), closed);
        let is_free = |fake: &Fake| matches!(fake.window.state.hears, Hears::Leader(_));

        // The letters go to the filter, also one that is a key of the view, but not what is still held.
        fake.presses("o");
        fake.gets(rune::Key::Text("o".to_owned()), true);
        fake.writes("bo");
        fake.frame();
        let open = |rows: &str| format!("{closed}\nOpen: repos, with 'bo'\n{rows}");
        assert_eq!(words_of(&mut fake), open("books"));
        fake.system_key(rune::Key::Enter);
        fake.frame();
        assert_eq!(words_of(&mut fake), open("✓ books"));
        fake.system_key(rune::Key::Escape);
        fake.frame();
        assert_eq!(words_of(&mut fake), closed);
        assert!(is_free(&fake));

        // A click beside it closes it too, and does nothing else.
        fake.press("view-0-1-0");
        assert!(!is_free(&fake));
        fake.press("view-0-1-1");
        fake.frame();
        assert_eq!(words_of(&mut fake), closed);
        assert!(is_free(&fake));

        // One writes in the card at once, and what one wrote stays when it closes.
        fake.presses("r");
        fake.gets(rune::Key::Text("r".to_owned()), true);
        fake.writes("fi");
        fake.system_key(rune::Key::Escape);
        assert!(is_free(&fake));
        fake.presses("r");
        fake.writes("ne");
        fake.frame();
        fake.called();
        // There are two parts, so this comes back to the first, and goes on again.
        for nth in [1, 0, 1] {
            fake.system_key(rune::Key::Tab);
            assert_eq!(fake.window.state.views[0].spot(), nth);
        }
        fake.gets(rune::Key::Enter, false);
        fake.frame();
        let called = fake.called();
        let press = called.iter().find(|(name, _)| *name == "plugin.press");
        assert_eq!(press.unwrap().1["args"], "{\"text\":\"fine\"}");
        let says = called.iter().rfind(|(name, _)| *name == "plugin.shows");
        assert_eq!(says.unwrap().1["words"], closed);
        assert!(is_free(&fake));

        // Its own keys, and then the way back of the head.
        fake.presses("nv");
        fake.gets(rune::Key::Escape, false);
        fake.frame();
        assert_eq!(words_of(&mut fake), format!("{closed}nv<"));
    }

    #[test]
    fn the_head_of_a_view_stands_in_the_bar_of_its_page_and_a_command_opens_and_closes_it() {
        let mut fake = Fake::new(1, pane(1));
        let work = work_of(&fake.server);
        fake.server
            .send_replace(with_page(work, "Pull requests", 7));
        let (tell, shows) = watch::channel(None);
        fake.window.state.machines[0].link.shows = shows;
        fake.frame();
        let goes = |fake: &mut Fake, page: Option<&str>| {
            let page = page.map(str::to_owned);
            let account = None;
            tell.send_replace(Some(Goes::Page { page, account }));
            fake.frame();
        };
        goes(&mut fake, Some("board"));
        assert_eq!(fake.window.state.shown_page(), Some(Which::Tasks));
        goes(&mut fake, Some("pulls"));
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": FLOATS}));
        fake.frame();
        assert!(fake.has_text("Top") && !fake.has_text("Further down"));
        // Whoever typed when it came pressed nothing in it, until a key such as j.
        fake.called();
        fake.presses("n");
        fake.frame();
        assert!(told_words(&mut fake).is_none());
        fake.presses("jn");
        fake.frame();
        assert!(words_of(&mut fake).ends_with("did n"));
        fake.presses("G");
        fake.waits_for(0.5);
        assert!(!fake.has_text("Top") && fake.has_text("Further down"));
        // A menu needs the part that it stands at.
        fake.presses("r");
        assert!(matches!(fake.window.state.hears, Hears::Leader(_)));
        goes(&mut fake, None);
        assert!(matches!(fake.window.state.shown, Shown::Tab(_)));
    }

    #[test]
    fn a_page_with_no_head_goes_back_by_its_own_key_and_then_closes() {
        let code = r#"import { Key, Text } from "@kea/view";
let isOne = true;
export const render = () => <><Text>{isOne ? "One" : "All"}</Text>
{isOne && <Key name="Escape" onPress={() => { isOne = false; }} />}</>;"#;
        let mut fake = Fake::new(1, pane(1));
        let work = work_of(&fake.server);
        fake.server
            .send_replace(with_page(work, "Pull requests", 7));
        fake.frame();
        turns_page(&mut fake);
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": code}));
        fake.frame();
        assert!(fake.has_text("Pull requests") && fake.has_text("One"));
        fake.system_key(rune::Key::Escape);
        fake.frame();
        assert!(fake.has_text("All"));
        assert!(matches!(fake.window.state.shown, Shown::Page(..)));
        fake.system_key(rune::Key::Escape);
        assert!(matches!(fake.window.state.shown, Shown::Tab(_)));
    }

    /// The other computer can be one with private work, and its plugins have the logins there.
    #[test]
    fn a_window_has_only_the_pages_of_its_own_computer() {
        let mut fake = Fake::two();
        let there = work_of(&fake.other);
        fake.other_is(with_page(there, "There", 7));
        assert_eq!(page_icons(&fake), Vec::<String>::new());
        turns_page(&mut fake);
        assert!(matches!(fake.window.state.shown, Shown::Tab(_)));

        let here = work_of(&fake.server);
        fake.server.send_replace(with_page(here.clone(), "Here", 8));
        fake.frame();
        assert_eq!(page_icons(&fake), ["Here"]);
        turns_page(&mut fake);
        assert_eq!(fake.window.state.focused_view().unwrap().machine, HERE);

        // When the plugin goes, the page stays and can be closed, and there is no way back to it.
        let none = Work {
            views: Vec::new(),
            ..here
        };
        fake.server.send_replace(Server::Known(Arc::new(none)));
        fake.frame();
        assert_eq!(page_icons(&fake), Vec::<String>::new());
        assert!(matches!(fake.window.state.shown, Shown::Page(..)));
        fake.system_key(rune::Key::Escape);
        assert!(matches!(fake.window.state.shown, Shown::Tab(_)));
        turns_page(&mut fake);
        assert!(matches!(fake.window.state.shown, Shown::Tab(_)));
    }

    /// A server whose plugin says these names, the active one first.
    fn with_accounts(work: Work, load: u64, names: &[&str]) -> Server {
        let mut server = with_page(work, "Pull requests", load);
        if let Server::Known(work) = &mut server {
            let view = &mut Arc::make_mut(work).views[0];
            view.accounts = names.iter().map(|name| (*name).to_owned()).collect();
            view.memory = true;
        }
        server
    }

    /// What the page asks each of the two computers.
    fn page_asks(fake: &mut Fake) -> [Vec<(&'static str, Value)>; 2] {
        fake.frame();
        let own = fake.called();
        let own = own
            .into_iter()
            .filter(|(name, _)| name.starts_with("plugin."));
        let mut there = Vec::new();
        while let Ok(want) = fake.other_wants.try_recv() {
            if let Want::Call {
                command,
                args,
                done,
                ..
            } = want
            {
                fake.waits.push(done);
                there.push((name(command), Value::from(args)));
            }
        }
        there.retain(|(name, _)| name.starts_with("plugin."));
        [own.collect(), there]
    }

    /// The rows of the open menu.
    fn account_rows(fake: &Fake) -> Vec<String> {
        let all = fake.window.elements().into_iter();
        let rows = all.filter(|one| one.role == "menuitemradio");
        rows.filter_map(|one| one.label).collect()
    }

    const SWITCH: &str = "plugin-page-account";

    /// What one presses must go out with the name that one sees, and nothing but a press changes that name.
    #[test]
    fn a_page_acts_with_the_account_that_it_shows_and_only_a_person_changes_it() {
        let mut fake = Fake::two();
        let (here, there) = (work_of(&fake.server), work_of(&fake.other));
        fake.other_is(with_accounts(there.clone(), 7, &["grace", "ada"]));
        fake.server
            .send_replace(with_accounts(here.clone(), 8, &["ada", "bot"]));
        fake.frame();
        turns_page(&mut fake);
        let asks = |name: &str| {
            let args = json!({"plugin": "pulls", "account": name, "memory": true});
            vec![("plugin.view", args)]
        };
        assert_eq!(page_asks(&mut fake), [asks("ada"), vec![]]);

        // The active one here changes in a terminal. The page stays.
        fake.server
            .send_replace(with_accounts(here.clone(), 8, &["bot", "ada"]));
        fake.frame();
        assert!(fake.has_text("ada") && !fake.has_text("bot"));

        fake.press(SWITCH);
        fake.frame();
        assert_eq!(account_rows(&fake), ["bot", "ada", "grace"]);
        page_asks(&mut fake);
        fake.system_key(rune::Key::Down);
        fake.system_key(rune::Key::Enter);
        assert_eq!(page_asks(&mut fake), [vec![], asks("grace")]);
        let height = |fake: &Fake| {
            let all = fake.window.elements();
            let is_it = |one: &&rune::ElementInfo| one.key.as_deref() == Some(SWITCH);
            all.iter().find(is_it).unwrap().rect[1]
        };
        let in_bar = height(&fake);
        let code = r#"import { Accounts, Button, call } from "@kea/view";
export const render = () => <><box h={90} /><row><Button onPress={() => call("add", { account: "ada" })}>Add</Button><Accounts /></row></>;"#;
        fake.did(json!({"plugin": "pulls", "load": 7, "kept": 0, "state": "null", "code": code}));
        fake.frame();
        assert!(fake.has_text("grace") && height(&fake) > in_bar + 80.0);
        page_asks(&mut fake);
        let enter = rune::Key::Enter;
        fake.gets(enter.clone(), false);
        fake.gets(enter.clone(), false);
        let [own, pressed] = page_asks(&mut fake);
        assert_eq!(own, []);
        assert_eq!(pressed[0].0, "plugin.press");
        assert_eq!(pressed[0].1["account"], "grace");

        // Its computer goes away: no other one takes over, also when this one has the name too.
        fake.server
            .send_replace(with_accounts(here.clone(), 8, &["ada"]));
        fake.other_away();
        assert!(fake.has_text("grace") && fake.has_text("Not connected") && fake.has_text("Add"));
        fake.gets(enter, false);
        let [own, away] = page_asks(&mut fake);
        assert!(own.is_empty() && away.iter().all(|(name, _)| *name != "plugin.press"));
        fake.press(SWITCH);
        fake.frame();
        assert_eq!(account_rows(&fake), ["ada", "grace"]);
        fake.system_key(rune::Key::Escape);
        assert!(matches!(fake.window.state.shown, Shown::Page(..)));

        // With one there is nothing to switch.
        fake.other_is(Server::Known(Arc::new(there)));
        fake.press(SWITCH);
        fake.system_key(rune::Key::Up);
        fake.system_key(rune::Key::Enter);
        fake.frame();
        assert!(fake.has_text("ada") && !fake.has_text("grace"));
        let all = fake.window.elements();
        assert!(all.iter().all(|one| one.key.as_deref() != Some(SWITCH)));
    }

    /// Also for a state that comes from the server, where no person did anything.
    #[test]
    fn what_a_view_says_moves_and_nothing_else() {
        let code = r##"import { Item, List, Text } from "@kea/view";
export const render = (n) => <>
  <box h={50}>{n % 2 ? <box label="fades" key="f" w={50} h={50} fill="#ff0000" enter="fade spring:1" exit="fade spring:1">
    <box label="inside" w={9} h={9} /></box> : null}</box>
  <box label="slides" key={n} w={50} h={50} fill="#ff0000" enter="slide-left:300 spring:1" />
  {n % 2 ? <box label="still" w={50} h={50} fill="#00ff00" /> : null}
  <List><Item key={n}><Text>{n}</Text></Item></List></>;"##;
        let mut fake = shows_view(code, "2");
        let rest = drawn(&fake, "slides")[0].0[0];
        assert!(
            !fake.window.animating(),
            "it is there at once when the pane shows"
        );
        gives_view(&mut fake, 7, 1, None, "3");
        let (fades, slides) = (drawn(&fake, "fades"), drawn(&fake, "slides"));
        assert!(fades[0].1 < 0.5, "{fades:?}");
        assert!(slides[0].0[0] > rest + 100.0, "{slides:?}");
        assert_eq!(drawn(&fake, "still")[0].1, 1.0);
        assert_eq!((drawn(&fake, "2").len(), drawn(&fake, "3")[0].1), (0, 1.0));
        fake.waits_for(4.0);
        assert_eq!(drawn(&fake, "fades")[0].1, 1.0);
        assert_eq!(drawn(&fake, "slides")[0].0[0], rest);
        assert!(!fake.window.animating());
        gives_view(&mut fake, 7, 2, None, "4");
        let goes = drawn(&fake, "fades");
        assert!(goes.len() == 1 && goes[0].1 > 0.5, "{goes:?}");
        assert!(drawn(&fake, "still").is_empty());
        fake.waits_for(4.0);
        assert!(drawn(&fake, "fades").is_empty() && !fake.window.animating());
    }

    /// What comes into an element later has no motion, when only the element has one.
    #[test]
    fn what_is_in_an_element_that_moves_does_not_fade() {
        let code = r##"export const render = (n) => <box w={90} h={90} enter="fade spring:1">
  {n > 1 ? <box label="later" w={9} h={9} fill="#ff0000" /> : null}</box>;"##;
        let mut fake = shows_view(code, "1");
        gives_view(&mut fake, 7, 1, None, "2");
        assert_eq!(drawn(&fake, "later")[0].1, 1.0);
        gives_view(&mut fake, 7, 2, None, "1");
        assert!(drawn(&fake, "later").is_empty());
        assert!(!fake.window.animating());
    }

    /// With `grow`, a card with more padding is wider than the others.
    #[test]
    fn equal_columns_do_not_depend_on_what_is_in_them() {
        let code = r##"export const render = (w) => <col w={w}><box minCol={220} gap={12}>{[0, 16, 60].map((pad) =>
  <col label="card" pad={pad} border="line"><text>{"word ".repeat(pad)}</text></col>)}</box></col>;"##;
        let mut fake = shows_view(code, "640");
        let cards = |fake: &Fake| -> Vec<_> {
            let all = drawn(fake, "card").into_iter();
            all.map(|([x, _, w, _], _)| (x - SIDE, w)).collect()
        };
        assert_eq!(cards(&fake), [(0.0, 314.0), (326.0, 314.0), (0.0, 314.0)]);
        gives_view(&mut fake, 7, 1, None, "400");
        assert_eq!(cards(&fake), [(0.0, 400.0)].repeat(3));
    }

    #[test]
    fn a_loop_in_a_view_moves() {
        let code = r##"export const render = () => <box label="turns" w={50} h={50} fill="#ff0000" loop="slide:1:1:0" />;"##;
        let mut fake = shows_view(code, "1");
        let place = |fake: &Fake| drawn(fake, "turns")[0].0[0];
        let from = place(&fake);
        fake.waits_for(0.4);
        // It goes as far as it is wide.
        let went = place(&fake) - from;
        assert!((5.0..50.0).contains(&went), "{went}");
    }

    #[test]
    fn a_press_after_one_without_an_end_works() {
        let code = r#"import { Button } from "@kea/view";
let n = 0;
export const render = () => <><Button onPress={() => { for (;;); }}>Hangs</Button><Button onPress={() => { n++; }}>{n}</Button></>;"#;
        let mut fake = shows_view(code, "1");
        let enter = rune::Key::Enter;
        fake.presses("k");
        fake.gets(enter.clone(), false);
        let says = told_words(&mut fake).unwrap()["words"].to_string();
        assert!(says.contains("did not work"), "{says}");
        fake.presses("j");
        fake.gets(enter, false);
        assert_eq!(told_words(&mut fake).unwrap()["words"], "[Hangs]\n[1]");
    }

    /// Somebody who writes and does not look must not press what comes to the place of the field.
    #[test]
    fn keys_after_a_field_that_went_press_nothing() {
        let code = r#"import { Button, call, Field } from "@kea/view";
let open = true;
export const render = () => <>{open && <Field name="who" onEnter={() => { open = false; }} />}
<Button onPress={() => call("delete")}>Delete</Button></>;"#;
        let mut fake = shows_view(code, "1");
        let enter = rune::Key::Enter;
        fake.gets(enter.clone(), false);
        fake.gets(enter.clone(), false);
        fake.writes("a");
        fake.frame();
        assert!(matches!(fake.window.state.hears, Hears::Field(..)));
        for _ in 0..3 {
            fake.gets(enter.clone(), false);
        }
        assert_eq!(told_words(&mut fake).unwrap()["words"], "[Delete]");
        // Space is the leader in a view, and G goes to the last one.
        fake.presses(" G");
        fake.gets(enter.clone(), false);
        assert!(matches!(
            fake.window.state.hears,
            Hears::Leader(Leader::Ended | Leader::Off)
        ));
        let pressed = |fake: &mut Fake| {
            fake.called()
                .iter()
                .any(|(name, _)| *name == "plugin.press")
        };
        assert!(!pressed(&mut fake));
        fake.presses("j");
        fake.gets(enter, false);
        assert!(pressed(&mut fake));
    }

    #[test]
    fn a_new_version_begins_again_when_it_cannot_take_what_the_old_one_remembered() {
        let old = r#"import { Button } from "@kea/view";
export const save = () => ({ n: 5 });
export const render = () => <Button onPress={() => { throw new Error("oh"); }}>old</Button>;"#;
        let mut fake = shows_view(old, "1");
        fake.presses("k");
        fake.gets(rune::Key::Enter, false);
        let says = |fake: &mut Fake| {
            told_words(fake).unwrap()["words"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert!(says(&mut fake).contains("did not work"));
        // An error of the old version is none of the new one.
        gives_view(&mut fake, 8, 0, Some(&old.replace("old<", "newer<")), "1");
        assert_eq!(says(&mut fake), "[newer]");
        let new = r#"let n = 1;
export const restore = (old) => { n = old; };
export const render = () => <text>{n.toFixed(1)}</text>;"#;
        gives_view(&mut fake, 9, 0, Some(new), "1");
        let words = says(&mut fake);
        assert!(
            words.starts_with("1.0\n") && words.contains("the old one remembered"),
            "{words}"
        );
        let notice = fake.window.state.views[0].notice().unwrap();
        assert!(notice.contains("the old one remembered"), "{notice}");
    }

    /// It goes away from the mouse and comes back, each time because of what it hears.
    #[test]
    fn a_mouse_that_does_not_move_is_heard_once() {
        let code = r##"let over = false, times = 0;
export const render = () => <box h={300}><text>{times}</text><box label="shy" pin={{ left: over ? 500 : 0, top: 0 }} w={100} h={100}
  fill="#ff0000" onHover={(on) => { over = on; times++; }} /></box>;"##;
        let mut fake = shows_view(code, "1");
        let area = fake.window.state.area().unwrap().0;
        let (x, y) = (area.x + 50.0, area.y + 80.0);
        fake.window.pointer_move(x, y);
        fake.waits_for(1.0);
        assert_eq!(told_words(&mut fake).unwrap()["words"], "1\nshy");
        // What it did not hear comes with the next move.
        fake.window.pointer_move(x + 1.0, y);
        fake.waits_for(1.0);
        assert_eq!(told_words(&mut fake).unwrap()["words"], "2\nshy");
        // One move can bring the mouse there and out of the pane.
        fake.window.pointer_move(x, y);
        fake.frame();
        fake.window.pointer_move(5.0, y);
        fake.waits_for(1.0);
        assert!(drawn(&fake, "shy")[0].0[0] < x);
    }

    #[test]
    fn a_picture_is_asked_for_again_when_the_connection_ended() {
        let mut fake = shows_view(
            r#"export const render = () => <picture src="a.png" />;"#,
            "1",
        );
        let asks = |fake: &mut Fake| {
            fake.called()
                .iter()
                .any(|(name, _)| *name == "plugin.picture")
        };
        assert!(asks(&mut fake));
        fake.frame();
        assert!(!asks(&mut fake));
        fake.waits.clear();
        fake.frame();
        fake.frame();
        assert!(asks(&mut fake));
    }

    #[test]
    fn words_that_stand_below_each_other_begin_at_the_same_edge() {
        let mut fake = Fake::new(1, pane(1));
        fake.has_tasks(&[(1, json!({ "state": "next" }), 5)]);
        fake.window
            .update(|s, tx| s.does(Did::Chose(Choice::Act(Action::Tasks)), tx));
        fake.frame();
        let all = fake.window.elements();
        // The first one from there with these words: its left and its right end.
        let place = |says: &str, from: f32| {
            let is_it =
                |one: &&rune::ElementInfo| one.text.as_deref() == Some(says) && one.rect[0] >= from;
            let [x, _, w, _] = all.iter().find(is_it).unwrap().rect;
            (x, x + w)
        };
        let begins = place("Now", SIDE).0;
        assert_eq!(begins, SIDE + layout::INNER);
        assert_eq!(place("t", SIDE).0, begins);
        assert_eq!(place("Next", SIDE).0, begins);
    }

    /// Its top and its bottom.
    fn ends(all: &[rune::ElementInfo], key: &str) -> (f32, f32) {
        let one = all.iter().find(|one| one.key.as_deref() == Some(key));
        let [_, y, _, h] = one.unwrap_or_else(|| panic!("no {key}")).rect;
        (y, y + h)
    }

    #[test]
    fn the_first_row_has_room_below_the_header_and_the_buttons_stand_in_one_line() {
        let mut fake = Fake::new(1, pane(1));
        let two = [(1000, "shop", 1), (1001, "bar", 2)]
            .map(|(id, name, pane)| project(id, name, vec![tab(id, &[pane])]));
        fake.has(two.into());
        fake.has_tasks(&[(1, json!({ "state": "done" }), 5)]);
        fake.window
            .update(|s, tx| s.does(Did::Chose(Choice::Act(Action::Tasks)), tx));
        fake.frame();
        let all = fake.window.elements();
        // The line of the header is its last point.
        // As much room as beside a row.
        assert_eq!(ends(&all, "project-0-1000").0, TITLE + 8.0);
        assert_eq!(ends(&all, "task-0-1").0, TITLE + 8.0 + 32.0 + 2.0);
        let foot = ["find", "bell", "page-Tasks", "page-Settings"].map(|key| ends(&all, key));
        assert_eq!(foot, [(620.0, 652.0); 4]);
    }

    /// How wide the text shows, and its left edge.
    fn seen(fake: &mut Fake, says: &str) -> (f32, f32) {
        fake.frame();
        let all = fake.window.elements();
        let one = all.iter().find(|one| one.text.as_deref() == Some(says));
        let [x, _, w, _] = one.unwrap_or_else(|| panic!("no {says}")).rect;
        (w, x)
    }

    #[test]
    fn what_is_wrong_has_room_beside_a_title_of_any_length() {
        let mut fake = Fake::new(1, pane(1));
        let mut long = tab(1000, &[1]);
        long.name = Some("a title that is much longer than half of the window ".repeat(4));
        let mut work = Work {
            projects: vec![project(1, "shop", vec![long.clone()])],
            ..Work::default()
        };
        work.statuses = vec![crate::sidebar::tests::status(
            1,
            json!({ "state": "error" }),
        )];
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.frame();
        if let Some(What::Terminal(terminal)) = fake.window.state.what(HERE.on(PaneId(1))) {
            terminal.writes("fine");
        }
        fake.window.update(|s, tx| s.act(Action::Sidebar, tx));
        for width in [520.0, 700.0, 1000.0] {
            fake.window.set_viewport((width, 700.0), 1.0);
            fake.window.state.wrong_key = None;
            let font = fake.window.state.theme.font;
            let (wide, x) = seen(&mut fake, "The agent failed");
            assert!(
                wide >= advance("The agent failed", font) - 1.0,
                "{wide} at {x} in {width}"
            );
            assert!(x + wide <= width);
            // The words of a fault can be cut, and one still sees that there is one.
            let fault = "shortcuts.toml, line 3: there is no such command";
            fake.window.state.wrong_key = Some(fault.to_owned());
            let (wide, x) = seen(&mut fake, fault);
            assert!(
                wide >= 60.0 && x + wide <= width,
                "{wide} at {x} in {width}"
            );
            seen(&mut fake, "The agent failed");
        }
    }

    #[test]
    fn the_plus_of_a_project_opens_a_tab_there_and_folds_nothing() {
        let mut fake = Fake::new(1, pane(1));
        let two = [(1000, "shop", 1), (1001, "bar", 2)]
            .map(|(id, name, pane)| project(id, name, vec![tab(id, &[pane])]));
        fake.has(two.into());
        fake.called();
        // The other project than the one in front.
        fake.press("new-tab-0-1001");
        let args = json!({ "project": 1001, "app": "empty" });
        assert_eq!(fake.called(), [("tab.new", args)]);
        assert_eq!(fake.called(), []);
    }

    #[test]
    fn the_foot_of_the_sidebar_is_whole_at_every_height() {
        let mut fake = Fake::new(1, pane(1));
        let two = [(1000, "shop", 1), (1001, "bar", 2)]
            .map(|(id, name, pane)| project(id, name, vec![tab(id, &[pane])]));
        fake.has(two.into());
        for height in 200..260 {
            let height = height as f32;
            let size = (SIDE + 1000.0, height);
            fake.window.set_viewport(size, 1.0);
            fake.frame();
            let all = fake.window.elements();
            assert_eq!(ends(&all, "find"), (height - 40.0, height - 8.0));
            // The rows scroll when they would go into it.
            assert!(ends(&all, "projects").1 <= height - 48.0);
        }
    }

    #[test]
    fn a_row_that_says_its_computer_has_two_lines_and_the_list_counts_both() {
        let mut fake = Fake::two();
        let tabs = (10..16).map(|id| tab(id, &[id])).collect();
        fake.other_is(Server::Known(Arc::new(Work {
            projects: vec![project(1, "bar", tabs)],
            ..Work::default()
        })));
        // Rows of one line would all fit here.
        fake.window.set_viewport((SIDE + 1000.0, 462.0), 1.0);
        fake.frame();
        let all = fake.window.elements();
        let of = |key: &str| ends(&all, key);
        let high = |key: &str| of(key).1 - of(key).0;
        assert_eq!((high("tab-0-10"), high("tab-1-10")), (32.0, 50.0));
        assert_eq!(of("tab-1-11").0, of("tab-1-10").1 + 2.0);
        let top = of("tab-0-10").0;
        fake.window
            .wheel_event(rune::WheelEvent::new(0.0, -40.0).at(40.0, top + 4.0));
        fake.frame();
        assert_ne!(ends(&fake.window.elements(), "tab-0-10").0, top);
    }

    #[test]
    fn the_keys_always_show_the_whole_chosen_task_and_the_first_one_with_the_name_of_its_group() {
        let mut fake = Fake::new(1, pane(1));
        let tasks = (1..10).map(|id| (id, json!({ "state": "next" }), id));
        fake.has_tasks(&tasks.collect::<Vec<_>>());
        fake.window.update(|s, tx| s.open_tasks(tx));
        let height = 263.0;
        fake.window.set_viewport((SIDE + 1000.0, height), 1.0);
        fake.frame();
        for key in [rune::Key::Down, rune::Key::Up] {
            for _ in 0..20 {
                fake.system_key(key.clone());
                fake.frame();
                fake.frame();
                let id = fake.window.state.chosen_id().unwrap();
                let (top, end) = ends(&fake.window.elements(), &format!("task-0-{id}"));
                let least = if id == 1 { TITLE + 40.0 } else { TITLE };
                assert!(top >= least && end <= height, "{id}: {top} to {end}");
            }
        }
    }

    #[test]
    fn a_notification_about_a_task_opens_the_task_as_long_as_it_is_there() {
        let mut fake = Fake::new(1, pane(1));
        let done = json!({ "state": "done" });
        fake.has_tasks(&[(1, done.clone(), 1), (2, json!({ "state": "next" }), 2)]);
        let about = |id: u64, task: u64| {
            let from = json!({ "who": "kea", "task": task });
            told(id, from, &format!("task/{task}"), "new", json!([]))
        };
        fake.says(vec![about(7, 1), about(8, 5)]);
        let goes = |fake: &mut Fake, id: u64| {
            let choice = Choice::Notice(HERE.on(id), None);
            fake.window.update(|s, tx| s.pick(choice, tx));
            fake.frame();
        };
        // Nobody has it any more.
        goes(&mut fake, 8);
        assert_eq!(fake.window.state.shown_page(), None);
        // Also one that is finished.
        goes(&mut fake, 7);
        assert_eq!(fake.window.state.shown_page(), Some(Which::Tasks));
        assert_eq!(fake.window.state.chosen_id(), Some(1));
    }

    #[test]
    fn a_chosen_task_stays_so_when_it_changes_and_another_takes_its_place_when_it_goes() {
        let person =
            json!({ "state": "waits", "pane": 1, "on": { "for": "person", "title": "Merge" } });
        let [next, done] = ["next", "done"].map(|state| json!({ "state": state }));
        let works = json!({ "state": "working", "pane": 1 });
        let mut fake = Fake::new(1, pane(1));
        fake.has_tasks(&[
            (1, done.clone(), 1),
            (2, next.clone(), 2),
            (3, works.clone(), 9),
            (4, works.clone(), 3),
            (5, person.clone(), 7),
            (6, done.clone(), 8),
        ]);
        fake.window.update(|s, tx| s.open_tasks(tx));
        let mut seen = Vec::new();
        for _ in 0..6 {
            seen.push(fake.window.state.chosen_id());
            fake.system_key(rune::Key::Down);
        }
        // What works, the oldest first, then what waits, and what is next. Then what was finished last.
        assert_eq!(seen, [4, 3, 5, 2, 6, 1].map(Some));
        // After the last one comes the first.
        assert_eq!(fake.window.state.chosen_id(), Some(4));
        let rest = [(2, next, 2), (3, works, 9), (5, person, 7)];
        fake.has_tasks(&[&rest[..], &[(4, done, 10)]].concat());
        assert_eq!(fake.window.state.chosen_id(), Some(4));
        fake.system_key(rune::Key::Up);
        assert_eq!(fake.window.state.chosen_id(), Some(2));
        fake.has_tasks(&[rest[1].clone(), rest[2].clone()]);
        assert_eq!(fake.window.state.chosen_id(), Some(5));
    }

    #[test]
    fn the_board_opens_with_this_project_alone() {
        let next = json!({ "state": "next" });
        let mut fake = Fake::new(1, pane(1));
        // A later 'project' takes the place of the first.
        let other = json!({ "state": "next", "project": 2000 });
        fake.has_tasks(&[(1, other, 1), (2, next, 2)]);
        fake.window.update(|s, tx| s.open_tasks(tx));
        assert_eq!(fake.window.state.chosen_id(), Some(2));
        // Nothing else is there to go to.
        fake.system_key(rune::Key::Up);
        assert_eq!(fake.window.state.chosen_id(), Some(2));
        fake.system_key(rune::Key::Tab);
        fake.system_key(rune::Key::Up);
        assert_eq!(fake.window.state.chosen_id(), Some(1));
        fake.window
            .update(|s, tx| s.does(Did::Chose(Choice::Act(Action::NextTab)), tx));
        fake.frame();
        fake.window.update(|s, tx| s.open_tasks(tx));
        assert_eq!(fake.window.state.chosen_id(), Some(2));
    }

    #[test]
    fn the_name_of_the_project_opens_a_small_list_to_show_the_tasks_of_all() {
        let mut fake = Fake::new(1, pane(1));
        let other = json!({ "state": "next", "project": 2000 });
        fake.has_tasks(&[(1, other, 1), (2, json!({ "state": "next" }), 2)]);
        fake.window.update(|s, tx| s.open_tasks(tx));
        fake.frame();
        let has_menu = |fake: &Fake| {
            let all = fake.window.elements();
            all.iter()
                .any(|one| one.key.as_deref() == Some("tasks-whose-menu"))
        };
        let opens = |fake: &mut Fake| {
            let (top, end) = ends(&fake.window.elements(), "tasks-whose");
            let all = fake.window.elements();
            let name = all
                .iter()
                .find(|one| one.key.as_deref() == Some("tasks-whose"));
            let x = name.unwrap().rect[0] + 8.0;
            fake.window.pointer_down(x, (top + end) / 2.0);
            fake.window.pointer_up(x, (top + end) / 2.0);
            fake.frame();
        };
        opens(&mut fake);
        assert!(has_menu(&fake));
        fake.system_key(rune::Key::Escape);
        fake.frame();
        assert!(!has_menu(&fake));
        assert!(fake.window.state.tasks.is_some());
        // It opens at the project that shows, and "All projects" is above it.
        opens(&mut fake);
        fake.system_key(rune::Key::Up);
        fake.system_key(rune::Key::Enter);
        fake.frame();
        assert!(!has_menu(&fake));
        fake.system_key(rune::Key::Up);
        assert_eq!(fake.window.state.chosen_id(), Some(1));
    }

    #[test]
    fn a_task_is_found_by_its_words_and_read_on_the_board() {
        let mut fake = Fake::new(1, pane(1));
        let titled = |title: &str| json!({ "state": "done", "title": title });
        fake.has_tasks(&[(1, titled("the cart"), 1), (2, titled("the search"), 2)]);
        fake.window.update(|s, tx| s.act(Action::FindTask, tx));
        assert_eq!(fake.window.state.chosen_id(), Some(2));
        fake.frame();
        fake.writes("cart");
        fake.frame();
        fake.system_key(rune::Key::Enter);
        assert_eq!(fake.window.state.shown_page(), Some(Which::Tasks));
        assert_eq!(fake.window.state.chosen_id(), Some(1));
    }

    #[test]
    fn a_long_title_of_a_task_goes_on_in_a_new_line_below_the_buttons() {
        let mut fake = Fake::new(1, pane(1));
        let title = "a title of many words ".repeat(12);
        let on = json!({ "for": "outside", "title": "an answer" });
        let waits = json!({ "state": "waits", "pane": 1, "on": on, "title": title.trim() });
        fake.has_tasks(&[(1, waits, 1)]);
        fake.window.update(|s, tx| s.open_tasks(tx));
        fake.frame();
        let all = fake.window.elements();
        let more = all.iter().find(|one| one.key.as_deref() == Some("more"));
        let more = more.unwrap().rect;
        // Right of the list.
        let is_it = |one: &&rune::ElementInfo| {
            let says = one.text.as_deref().unwrap_or_default();
            says.starts_with("a title of") && one.rect[0] > SIDE + 320.0
        };
        let title = all.iter().find(is_it).unwrap().rect;
        // Words that stay in one line go on over the end of their place.
        assert!(title[3] > 30.0, "{title:?}");
        assert!(title[1] > more[1] + more[3], "{title:?} of {more:?}");
    }

    #[test]
    fn a_late_text_of_a_task_is_not_that_of_the_one_chosen_since_then() {
        let next = json!({ "state": "next" });
        let mut fake = Fake::new(1, pane(1));
        fake.has_tasks(&[(1, next.clone(), 1), (2, next, 2)]);
        fake.called();
        fake.waits.clear();
        fake.window.update(|s, tx| s.open_tasks(tx));
        fake.system_key(rune::Key::Down);
        let shows = |id| ("task.show", json!({ "task": id }));
        assert_eq!(fake.called(), [shows(1), shows(2)]);
        let says = |fake: &mut Fake, nth: usize, id: u64, about: &str| {
            let task = json!({ "id": id, "project": 1000, "title": "t", "since": id, "state": "next", "about": about });
            let Value::Object(result) = json!({ "task": task }) else {
                unreachable!()
            };
            let _ = fake.waits.remove(nth).send(Ok(result));
            fake.frame();
        };
        says(&mut fake, 0, 1, "the first");
        assert!(!fake.sees("the first"));
        says(&mut fake, 0, 2, "the second");
        assert!(fake.sees("the second"));
    }

    #[test]
    fn a_thread_goes_in_the_order_of_time_and_a_long_brief_folds_above_it() {
        let mut fake = Fake::new(1, pane(1));
        fake.has_tasks(&[(1, json!({ "state": "working", "pane": 1 }), 1)]);
        fake.called();
        fake.waits.clear();
        fake.window.update(|s, tx| s.open_tasks(tx));
        fake.called();
        let entry = |number: u64, kind: &str, text: &str| json!({ "number": number, "since": 1, "kind": kind, "text": text });
        let mut answer = entry(4, "answer", "the answer");
        answer["to"] = json!(2);
        let Value::Object(result) = json!({
            "task": { "id": 1, "project": 1000, "title": "t", "since": 1, "state": "working", "pane": 1, "about": format!("the start\n\nthe rest{}", "\n\nmore".repeat(12)) },
            "thread": [entry(2, "question", "the question"), entry(3, "note", "the note"), answer],
        }) else {
            unreachable!()
        };
        // The first question is that for the texts.
        let _ = fake.waits.remove(0).send(Ok(result));
        fake.frame();
        let top = |fake: &Fake, says: &str| {
            let all = fake.window.elements();
            let one = all.iter().find(|one| one.text.as_deref() == Some(says));
            one.map(|one| one.rect[1])
        };
        let tops = ["the start", "the question", "the note", "the answer"];
        let tops = tops.map(|says| top(&fake, says).unwrap());
        assert!(tops.is_sorted(), "{tops:?}");
        assert_eq!(top(&fake, "the rest"), None);
        fake.system_key(rune::Key::Right);
        fake.frame();
        assert!(top(&fake, "the rest").unwrap() < top(&fake, "the question").unwrap());
    }

    #[test]
    fn a_task_names_who_was_in_a_pane_that_is_gone() {
        let mut fake = Fake::new(1, pane(1));
        fake.has_tasks(&[(1, json!({ "state": "done", "pane": 8 }), 1)]);
        fake.called();
        fake.waits.clear();
        fake.window.update(|s, tx| s.open_tasks(tx));
        fake.called();
        let entry = |number: u64, from: u64| json!({ "number": number, "since": 1, "kind": "note", "text": "a note", "from": from });
        let mut taxes = entry(2, 7);
        taxes["who"] = json!({ "name": "taxes", "app": "pi" });
        // The next two are of an older Kea: the task knows the first one of them.
        let Value::Object(result) = json!({
            "task": { "id": 1, "project": 1000, "title": "t", "since": 1, "state": "done", "pane": 8, "from": 9, "gave": { "app": "claude-code" }, "does": { "name": "mail" } },
            "thread": [taxes, entry(3, 9), entry(4, 6)],
        }) else {
            unreachable!()
        };
        let _ = fake.waits.remove(0).send(Ok(result));
        fake.frame();
        let all = fake.window.elements();
        for name in ["taxes", "Claude", "an agent"] {
            let shows = all.iter().any(|one| one.text.as_deref() == Some(name));
            assert!(shows, "{name}");
        }
    }

    #[test]
    fn a_task_is_cancelled_only_after_a_yes() {
        let mut fake = Fake::new(1, pane(1));
        fake.has_tasks(&[
            (1, json!({ "state": "next" }), 1),
            (2, json!({ "state": "next" }), 2),
        ]);
        fake.window.update(|s, tx| s.open_tasks(tx));
        let asks = |fake: &mut Fake| fake.window.update(|s, tx| s.act(Action::CancelTask, tx));
        asks(&mut fake);
        assert!(fake.window.state.asks_to_cancel());
        fake.system_key(rune::Key::Escape);
        assert!(!fake.window.state.asks_to_cancel());
        assert!(fake.window.state.tasks.is_some());
        // Enter alone keeps it, and a step goes to the other answer. The server of a test has no commands, so the
        // window complains when it cancels.
        asks(&mut fake);
        fake.system_key(rune::Key::Enter);
        assert!(!fake.window.state.asks_to_cancel());
        assert_eq!(fake.window.state.said.borrow().first(), None);
        asks(&mut fake);
        fake.system_key(rune::Key::Left);
        fake.system_key(rune::Key::Enter);
        assert!(!fake.window.state.asks_to_cancel());
        assert!(fake.window.state.said.borrow().first().is_some());
    }

    /// Nothing here is written: each held change goes back before its key is up.
    #[test]
    fn a_held_setting_shows_at_once_and_no_news_of_the_file_takes_it_back() {
        use rune::Key::{Down, Left, Right};
        let mut fake = Fake::new(1, pane(1));
        fake.window.update(|s, tx| s.open_page(tx));
        fake.system_key(Down);
        fake.system_key(Right);
        fake.system_key(Right);
        let size = |fake: &Fake| fake.window.state.theme.mono.size;
        assert_eq!(size(&fake), 16.0);
        let read = |text: &str| Settings::read(text, &Profile::choose(None).unwrap());
        fake.window.state.take_settings(read("line_height = 2"));
        assert_eq!(size(&fake), 16.0);
        assert_eq!(fake.window.state.settings.now.line_height, 2.0);
        fake.system_key(Left);
        fake.system_key(Left);
        fake.window.state.save_setting();
        assert!(fake.window.state.held_setting().is_none());
        // The file changes while the key is down, and then the first value is a new one.
        fake.system_key(Right);
        fake.window.state.take_settings(read("font.size = 20"));
        fake.system_key(Left);
        assert_eq!(size(&fake), 14.0);
        let held = fake.window.state.page.as_ref().unwrap().held.as_ref();
        assert_eq!(held.unwrap().before, "20");
        fake.window.state.page = None;
        fake.window.state.take_settings(read(""));
        fake.window.update(|s, tx| s.leave_page(tx));
        fake.window.update(|s, tx| s.open_page(tx));
        fake.system_key(Down);
        // A wrong file takes no change.
        fake.window.state.take_settings(read("font.size = 5"));
        fake.system_key(Right);
        assert_eq!(size(&fake), 14.0);
    }

    #[test]
    fn a_key_that_is_still_held_goes_neither_into_the_page_nor_out_of_it() {
        use rune::Key::{Down, Escape, Right};
        let mut fake = Fake::new(1, pane(1));
        let size = |fake: &Fake| fake.window.state.theme.mono.size;
        fake.window.update(|s, tx| s.open_page(tx));
        fake.system_key(Down);
        fake.window.update(|s, tx| s.leave_page(tx));
        fake.gets(Right, false);
        fake.typed_into();
        fake.window.update(|s, tx| s.open_page(tx));
        fake.gets(Right, true);
        assert_eq!(size(&fake), 14.0);
        fake.gets(Escape, false);
        assert!(fake.window.state.page.is_none());
        fake.gets(Escape, true);
        assert!(fake.typed_into().is_empty());
        fake.gets(Escape, false);
        assert_eq!(fake.typed_into(), [1]);
    }

    #[test]
    fn the_page_blinks_only_where_one_sees_its_cursor() {
        let mut fake = Fake::new(1, pane(1));
        assert!(!fake.window.state.page_blinks());
        fake.window.update(|s, tx| s.open_page(tx));
        assert!(fake.window.state.page_blinks());
        fake.window.update(|s, tx| s.find_theme(tx));
        assert!(!fake.window.state.page_blinks());
        fake.window.state.close_panel();
        fake.window.state.size = Some(((700.0, 500.0), 1.0));
        assert!(!fake.window.state.page_blinks());
    }

    #[test]
    fn a_comment_that_is_not_saved_stays_in_its_card() {
        let mut fake = Fake::new(1, pane(1));
        fake.has_editor(vec![project(1000, "shop", vec![tab(100, &[1])])], 1);
        let writing = Writing::new(HERE.on(PaneId(1)), "Why?");
        fake.window.state.hears = Hears::Comment(Box::new(writing));
        for ends in [Fake::refuses, Fake::loses] {
            fake.window.state.save_comment();
            ends(&mut fake);
            assert!(matches!(fake.window.state.hears, Hears::Comment(_)));
        }
        fake.window.state.hear(Hears::Leader(Leader::Off));
        assert!(fake.window.state.drafts.values().eq(["Why?"]));
    }

    #[test]
    fn a_header_names_the_project_only_when_its_pane_is_alone() {
        let mut fake = Fake::new(1, pane(1));
        let shows = |fake: &mut Fake, panes: &[u64], name: Option<&str>, lead| {
            let mut one = tab(10, panes);
            one.name = name.map(str::to_owned);
            let mut shop = project(1, "shop", vec![one]);
            shop.orchestrator = lead;
            fake.has(vec![shop]);
            fake.frame();
            let all = fake.window.elements().into_iter();
            let all = all.filter(|one| one.rect[0] >= SIDE && one.rect[1] < TITLE);
            let says = all.filter_map(|one| Some(one.text?.to_string()));
            // Not the folder.
            says.filter(|says| !says.starts_with(['/', '~']))
                .collect::<Vec<_>>()
        };
        let lead = Some(PaneId(1));
        assert_eq!(
            shows(&mut fake, &[1], Some("prices"), lead),
            ["shop / ", "prices"]
        );
        assert_eq!(
            shows(&mut fake, &[1], None, lead),
            ["shop / ", "Orchestrator"]
        );
        let split = shows(&mut fake, &[1, 2], Some("prices"), lead);
        assert_eq!(split, ["Orchestrator", "sh"]);
        let split = shows(&mut fake, &[1, 2, 3], Some("prices"), None);
        assert_eq!(split, ["sh", "sh", "sh"]);
    }

    #[test]
    fn a_double_click_on_a_title_names_the_pane() {
        let mut fake = Fake::new(1, nested());
        let title = (700.0, 18.0);
        let opens = |fake: &mut Fake| {
            // Two clicks that follow each other, and not the last ones.
            fake.waits_for(1.0);
            fake.mouse(title, title);
            fake.mouse(title, title);
            assert!(matches!(fake.window.state.hears, Hears::Name(_)));
            fake.called();
        };
        let types = |fake: &mut Fake, text: &str| {
            for key in text.chars() {
                fake.gets(rune::Key::Text(key.to_string()), false);
            }
        };
        let named = |fake: &Fake| {
            let state = &fake.window.state;
            let pane = state.shown_pane(HERE.on(PaneId(2))).unwrap();
            state.name_of(HERE.on(PaneId(2)), pane)
        };
        let calls = |name: &str| vec![("pane.rename", json!({ "pane": 2, "name": name }))];
        opens(&mut fake);
        // The first letter takes the place of all of the title. A Space is no leader here.
        types(&mut fake, "my server");
        fake.gets(rune::Key::Enter, true);
        assert_eq!(fake.called(), []);
        fake.gets(rune::Key::Enter, false);
        assert_eq!(fake.called(), calls("my server"));
        assert_eq!(named(&fake).as_deref(), Some("my server"));
        fake.refuses();
        assert_eq!(named(&fake), None);
        assert!(fake.typed_into().is_empty());
        // The next keys are for a program again: the first one, because the focus was refused too.
        fake.types("a");
        assert_eq!(fake.typed_into(), [1]);

        // Escape, and a title that nobody changed.
        opens(&mut fake);
        types(&mut fake, "x");
        fake.gets(rune::Key::Escape, false);
        opens(&mut fake);
        fake.gets(rune::Key::Enter, false);
        assert!(matches!(fake.window.state.hears, Hears::Leader(_)));
        assert_eq!(fake.called(), []);

        // A click elsewhere: in another pane, and in the footer.
        for elsewhere in [(100.0, 400.0), (100.0, 650.0)] {
            opens(&mut fake);
            types(&mut fake, "logs");
            fake.mouse(elsewhere, elsewhere);
            let called = fake.called();
            assert!(called.contains(&calls("logs")[0]), "{called:?}");
            fake.refuses();
        }

        // The pane goes while somebody writes.
        opens(&mut fake);
        types(&mut fake, "x");
        fake.shows(1, pane(1));
        fake.types("b");
        assert_eq!(fake.typed_into(), [1]);
    }

    /// A field without a width would get no keys, and they would go to the program.
    #[test]
    fn a_pane_without_room_for_its_title_gets_a_name_too() {
        let mut fake = Fake::new(2, split(Axis::Row, [(700, pane(1)), (9300, pane(2))]));
        fake.waits_for(1.0);
        fake.mouse((35.0, 18.0), (35.0, 18.0));
        fake.mouse((35.0, 18.0), (35.0, 18.0));
        fake.called();
        for key in "logs".chars() {
            fake.gets(rune::Key::Text(key.to_string()), false);
        }
        fake.gets(rune::Key::Enter, false);
        let named = [("pane.rename", json!({ "pane": 1, "name": "logs" }))];
        assert_eq!(fake.called(), named);
    }

    #[test]
    fn the_command_makes_the_pane_with_the_keys_the_orchestrator_and_ends_it() {
        let calls = |leads: Option<u64>| {
            let mut fake = Fake::empty();
            let mut shop = project(1, "shop", vec![tab(10, &[1, 2])]);
            shop.orchestrator = leads.map(PaneId);
            fake.has(vec![shop]);
            fake.frame();
            fake.called();
            fake.window.update(|s, tx| s.act(Action::Lead, tx));
            fake.called()
        };
        let makes = [("pane.orchestrator", json!({ "pane": 1 }))];
        assert_eq!(calls(None), makes);
        assert_eq!(calls(Some(2)), makes);
        let ends = [("pane.orchestrator", json!({ "pane": 1, "off": true }))];
        assert_eq!(calls(Some(1)), ends);
    }

    #[test]
    fn a_click_in_the_sidebar_shows_that_tab_and_gives_it_the_keys() {
        let mut fake = Fake::empty();
        let projects = || {
            let shop = project(1, "shop", vec![tab(10, &[1]), tab(11, &[2, 3])]);
            vec![shop, project(2, "bar", vec![tab(20, &[4])])]
        };
        fake.has(projects());
        fake.frame();
        fake.types("a");
        assert_eq!(fake.typed_into(), [1]);
        for (tab, pane) in [(11, 2), (20, 4), (10, 1)] {
            fake.readers.clear();
            fake.press(&format!("tab-0-{tab}"));
            assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(tab))));
            fake.types("b");
            assert_eq!(fake.typed_into(), [pane]);
        }
    }

    #[test]
    fn the_card_beside_the_sidebar_comes_after_a_rest_and_goes() {
        let mut fake = Fake::empty();
        let shop = project(1, "shop", vec![tab(10, &[1]), tab(11, &[2])]);
        fake.has(vec![shop]);
        fake.frame();
        let on = |fake: &mut Fake, key: &str| {
            let (top, end) = ends(&fake.window.elements(), key);
            fake.window.pointer_move(40.0, (top + end) / 2.0);
            fake.frame();
        };
        // Its left, top, and lower edge, when it shows.
        let card = |fake: &Fake| {
            let all = fake.window.elements();
            let card = all.iter().find(|one| one.key.as_deref() == Some("about"));
            card.map(|card| (card.rect[0], card.rect[1], card.rect[1] + card.rect[3]))
        };
        on(&mut fake, "tab-0-10");
        fake.waits_for(0.3);
        assert_eq!(card(&fake), None);
        fake.waits_for(0.2);
        let (left, top, _) = card(&fake).expect("a card after the rest");
        // It covers no row, and stands level with its own.
        assert!(left >= SIDE, "{left}");
        assert_eq!(top, ends(&fake.window.elements(), "tab-0-10").0);
        // The next row has it at once.
        on(&mut fake, "tab-0-11");
        fake.frame();
        assert_eq!(
            card(&fake).map(|card| card.1),
            Some(ends(&fake.window.elements(), "tab-0-11").0)
        );
        // The mouse leaves the sidebar.
        fake.window.pointer_move(SIDE + 500.0, 300.0);
        fake.waits_for(0.2);
        assert_eq!(card(&fake), None);
        // A scroll, a key, and a press take it, and it stays away while the mouse stays.
        for takes in 0..3 {
            on(&mut fake, "tab-0-10");
            fake.waits_for(0.5);
            assert!(card(&fake).is_some(), "{takes}");
            match takes {
                0 => {
                    let y = ends(&fake.window.elements(), "tab-0-10").0 + 4.0;
                    let wheel = rune::WheelEvent::new(0.0, 5.0).at(40.0, y);
                    fake.window.wheel_event(wheel)
                }
                1 => fake.presses("a"),
                _ => fake
                    .window
                    .pointer_down(40.0, ends(&fake.window.elements(), "tab-0-10").0 + 4.0),
            }
            fake.waits_for(0.5);
            assert_eq!(card(&fake), None, "{takes}");
            fake.window.pointer_up(40.0, 0.0);
            fake.window.pointer_move(SIDE + 500.0, 300.0);
            fake.waits_for(0.2);
        }
        // In a low window, the card of the last row moves up so that all of it shows.
        let low = ends(&fake.window.elements(), "tab-0-11").1 + 60.0;
        fake.window.set_viewport((SIDE + 1000.0, low), 1.0);
        fake.frame();
        on(&mut fake, "tab-0-11");
        fake.waits_for(0.5);
        let (.., end) = card(&fake).expect("a card at the bottom");
        assert!(end <= low, "{end} of {low}");
    }

    #[test]
    fn a_click_on_an_agent_or_its_orchestrator_gives_the_keys_to_that_one_of_the_split() {
        let mut fake = Fake::empty();
        let mut projects = vec![project(1, "shop", vec![tab(10, &[1, 2])])];
        projects[0].tabs[0].focus = Some(PaneId(2));
        let task = json!({ "id": 1, "project": 1, "title": "Prices", "from": 1, "since": 0, "state": "working", "pane": 2 });
        let work = Work {
            projects,
            tasks: vec![serde_json::from_value(task).unwrap()],
            ..Work::default()
        };
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.frame();
        for (row, pane) in [("tab-0-10", 1), ("agent-0-2", 2)] {
            fake.press(row);
            assert_eq!(fake.window.state.focus(), Some(HERE.on(PaneId(pane))));
        }
    }

    #[test]
    fn when_its_tab_is_closed_the_window_shows_the_one_that_takes_its_place() {
        let mut fake = Fake::empty();
        let both = |tabs: &[u64]| {
            let tabs = tabs.iter().map(|id| tab(*id, &[id + 100])).collect();
            vec![
                project(1, "bar", vec![tab(9, &[109])]),
                project(2, "shop", tabs),
            ]
        };
        // It has said nothing of a tab yet, and then the first one comes.
        fake.has(vec![]);
        assert_eq!(fake.window.state.has_nothing(), Some(HERE));
        fake.has(vec![project(1, "bar", vec![])]);
        assert!(fake.window.state.says().unwrap().contains("ctrl+b c"));
        fake.has(both(&[10, 11, 12]));
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(9))));

        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(11)), None, tx));
        for (left, shown) in [(&[10, 12][..], 12), (&[10], 10), (&[], 9)] {
            fake.has(both(left));
            assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(shown))));
            fake.types("a");
            assert_eq!(fake.typed_into(), [shown + 100]);
            fake.readers.clear();
        }
    }

    #[test]
    fn the_window_waits_for_the_tab_of_its_pane() {
        let with = |tabs| {
            let projects = vec![project(1, "shop", tabs)];
            [machine(
                "mac",
                Work {
                    projects,
                    ..Work::default()
                },
            )]
        };
        let asked = Shown::With(HERE.on(PaneId(2)));
        assert_eq!(asked.next(None, &with(vec![tab(10, &[1])])), asked);
        let both = with(vec![tab(10, &[1]), tab(11, &[3, 2])]);
        assert_eq!(asked.next(None, &both), Shown::Tab(HERE.on(TabId(11))));
    }

    #[test]
    fn each_pane_gets_the_size_of_its_place() {
        let mut fake = Fake::new(1, nested());
        let (w, h) = cell(fake.window.state.theme.mono);
        let fits = |width: f32, height: f32| {
            let [top, right, bottom, left] = layout::ROOM;
            let (cols, rows) = (
                (width - left - right) / w,
                (height - TITLE - top - bottom) / h,
            );
            (cols as u16, rows as u16)
        };
        let sizes = |fake: &mut Fake| {
            let heard = fake.heard().into_iter();
            heard.map(|(_, size, _)| size).collect::<Vec<_>>()
        };
        let below = fits(200.0, 495.0);
        let all = [fits(600.0, 660.0), fits(400.0, 165.0), below, below];
        assert_eq!(sizes(&mut fake), all);
        // A pane that goes gives its space away, and the others hear of it.
        fake.shows(1, split(Axis::Row, [(6000, pane(1)), (4000, pane(2))]));
        assert_eq!(sizes(&mut fake)[1], fits(400.0, 660.0));
    }

    #[test]
    fn the_window_has_the_theme_that_one_looks_at_in_the_panel_and_then_its_own_again() {
        let mut fake = Fake::new(1, pane(1));
        // It fails when a part that is kept, such as the sidebar, is not what it would be now.
        fake.window.verify_memos(rune::memo::MemoVerifyMode::STRICT);
        let own = Colours::of_kea();
        let shows = |fake: &mut Fake| {
            fake.frame();
            fake.window.state.theme.colours.clone()
        };
        let mut told = fake.window.state.changes.look.subscribe();
        fake.window.update(|s, tx| s.act(Action::Theme, tx));
        assert!(shows(&mut fake) == own);
        // Else the window would make all of its look again for each frame.
        assert!(!fake.window.state.dress());
        fake.window.update(|s, tx| s.panel().unwrap().step(1, tx));
        assert!(shows(&mut fake).is_light());
        fake.window.state.close_panel();
        assert!(shows(&mut fake) == own);
        // The programs hear only of the one that the person took.
        assert!(!told.has_changed().unwrap());

        // One that was saved, and then a wrong one.
        let new = Colours {
            ink: [255; 3],
            ..own
        };
        fake.window.state.colours.take(Ok(new.clone()));
        assert!(shows(&mut fake) == new);
        assert_eq!(*told.borrow_and_update(), look(&new));
        let wrong = Err("themes/a.toml, line 2".to_owned());
        fake.window.state.colours.take(wrong);
        assert!(shows(&mut fake) == new);
        let has_alert = |fake: &Fake| {
            let all = fake.window.elements();
            let alert = all.iter().find(|one| one.key.as_deref() == Some("trouble"));
            alert.map(|one| one.rect[0])
        };
        // Above the foot of the sidebar, and without one in the header.
        assert!(has_alert(&fake).unwrap() < SIDE);
        fake.window.update(|s, tx| s.act(Action::Sidebar, tx));
        fake.frame();
        assert!(has_alert(&fake).unwrap() < SIDE + 1000.0);
        let says = fake.window.state.trouble().unwrap();
        assert!(
            says.contains("line 2. The colours from before still work"),
            "{says}"
        );
    }

    #[test]
    fn new_settings_reach_every_pane_and_a_wrong_file_changes_nothing() {
        let mut fake = Fake::new(1, split(Axis::Row, [(5000, pane(1)), (5000, pane(2))]));
        let sizes = |fake: &mut Fake| {
            let heard = fake.heard().into_iter();
            heard.map(|(_, size, _)| size).collect::<Vec<_>>()
        };
        let before = sizes(&mut fake);
        let read = |text: &str| Settings::read(text, &Profile::choose(None).unwrap());
        let window = &mut fake.window.state;
        window.take_settings(read("status_bar.show = false\nfont.size = 28"));
        let after = sizes(&mut fake);
        assert_eq!(after.len(), 2);
        for (before, after) in before.iter().zip(&after) {
            assert!(after.0 <= before.0 / 2 && after.1 < before.1, "{after:?}");
        }
        // The header says it, and the font stays.
        let window = &mut fake.window.state;
        window.take_settings(read("font.size = 5"));
        assert!(window.trouble().unwrap().contains("line 1"));
        assert_eq!(window.theme.mono.size, 28.0);
        // A window that opened with a wrong file has no other machines, also when the file is right again.
        window.others = Others::Unknown;
        window.take_settings(read("[machines.pc]\naddresses = ['pc']"));
        assert!(window.trouble().unwrap().contains("open the window again"));
        window.take_settings(read(""));
        assert_eq!(window.trouble(), None);
    }

    #[test]
    fn the_words_of_plugins_take_only_the_room_that_is_left() {
        let mut fake = Fake::new(1, pane(1));
        // Each part of the header with its text, and where it begins and ends.
        let parts = |fake: &Fake| {
            let all = fake.window.elements().into_iter();
            let all = all.filter(|one| one.rect[0] >= SIDE && one.rect[1] < TITLE);
            let part = |one: rune::ElementInfo| {
                let [x, _, w, _] = one.rect;
                (one.text.unwrap_or_default().to_string(), x, x + w)
            };
            all.map(part).collect::<Vec<_>>()
        };
        let says = |fake: &mut Fake, count: usize| {
            let word = |at| FooterWord {
                plugin: format!("p{at}"),
                project: None,
                text: format!("The word number {at:02} of them all"),
                level: if at == 19 {
                    Level::Warning
                } else {
                    Level::Info
                },
                ring: None,
            };
            let work = fake.window.state.machines[0].server.now().unwrap();
            let work = Work {
                footer: (0..count).map(word).collect(),
                ..Work::clone(work)
            };
            fake.server.send_replace(Server::Known(Arc::new(work)));
            fake.frame();
            fake.frame();
        };
        let before = parts(&fake);
        let folder = before.iter().find(|(text, ..)| text.starts_with('/'));
        let folder = folder.unwrap().clone();
        says(&mut fake, 20);
        let after = parts(&fake);
        assert!(after.contains(&folder), "{after:?}");
        let words: Vec<_> = (after.iter())
            .filter(|(text, ..)| text.starts_with("The word"))
            .collect();
        assert!((2..20).contains(&words.len()), "{after:?}");
        let mut end = folder.2;
        for (at, (text, from, to)) in words.iter().enumerate() {
            // The one that warns stays when others have to go.
            let at = if at + 1 == words.len() { 19 } else { at };
            assert_eq!(*text, format!("The word number {at:02} of them all"));
            assert!(*from >= end + BESIDE, "{after:?}");
            end = *to;
        }
        assert!(end <= SIDE + 1000.0 - 48.0, "{after:?}");
        // One more would have had no room.
        let (_, from, to) = words[0];
        assert!(from - folder.2 < to - from + 4.0 * BESIDE, "{after:?}");
        says(&mut fake, 0);
        assert_eq!(parts(&fake), before);
    }

    #[test]
    fn a_ring_stands_in_the_foot_and_its_card_shows_under_the_mouse() {
        let mut fake = Fake::new(1, pane(1));
        let place = |fake: &Fake, key: &str| {
            let all = fake.window.elements().into_iter();
            let mut all = all.filter(|one| one.key.as_deref() == Some(key));
            all.next().map(|one| one.rect)
        };
        let count = |fake: &Fake, says: &str| {
            let all = fake.window.elements().into_iter();
            all.filter(|one| one.text.as_deref() == Some(says)).count()
        };
        let buttons = place(&fake, "page-Settings");
        let word = |plugin: &str, level, about: Option<&str>| FooterWord {
            plugin: plugin.to_owned(),
            project: None,
            text: format!("Of {plugin}"),
            level,
            ring: Some(kea_client::Ring {
                share: 6200,
                about: about.map(str::to_owned),
            }),
        };
        let says = |fake: &mut Fake, words: Vec<FooterWord>| {
            let work = fake.window.state.machines[0].server.now().unwrap();
            let work = Work {
                footer: words,
                ..Work::clone(work)
            };
            fake.server.send_replace(Server::Known(Arc::new(work)));
            fake.frame();
            fake.frame();
        };
        let week = word(
            "week",
            Level::Info,
            Some("Claude weekly: 62%\nResets Fri 10:00"),
        );
        says(&mut fake, vec![week.clone()]);
        let [x, y, w, h] = place(&fake, "ring-week").unwrap();
        assert_eq!((x + w, y, h), (SIDE - 10.0, 620.0, 32.0));
        assert_eq!(place(&fake, "page-Settings"), buttons);
        // Its lines are in the card, inside the sidebar, and nothing is in the header.
        let all = fake.window.elements();
        let line = all
            .iter()
            .find(|one| one.text.as_deref() == Some("Resets Fri 10:00"));
        let [from, top, wide, high] = line.unwrap().rect;
        assert!(from > 0.0 && from + wide <= SIDE - 8.0 && top + high < y);
        assert_eq!(count(&fake, "Of week"), 0);

        // Four have no room beside the buttons. The one that warns stays, and the order too.
        let four = ["a", "b", "c"].map(|plugin| word(plugin, Level::Info, None));
        let mut four = four.to_vec();
        four.push(word("week", Level::Warning, None));
        says(&mut fake, four);
        let there = ["a", "b", "c", "week"].map(|one| place(&fake, &format!("ring-{one}")));
        let there = there.map(|at| at.map(|[x, ..]| x));
        assert_eq!(there, [Some(x - 72.0), Some(x - 36.0), None, Some(x)]);
        assert_eq!(count(&fake, "Of week"), 1);

        fake.window
            .update(|s, tx| s.does(Did::Chose(Choice::Act(Action::Sidebar)), tx));
        fake.frame();
        assert_eq!(place(&fake, "ring-week"), None);
        assert_eq!(count(&fake, "Of week"), 0);
    }

    #[test]
    fn the_cross_closes_its_own_pane() {
        let mut fake = Fake::new(1, nested());
        fake.called();
        // Of 2, which is not the active one.
        fake.mouse((980.0, 18.0), (980.0, 18.0));
        assert_eq!(fake.called(), [("pane.close", json!({ "pane": 2 }))]);
    }

    #[test]
    fn after_the_leader_a_key_is_for_kea() {
        let mut fake = Fake::new(1, nested());
        fake.called();
        fake.presses("a ^l");
        assert_eq!(fake.called(), [("pane.focus", json!({ "pane": 3 }))]);
        fake.presses("b^x");
        assert_eq!(fake.called(), [("pane.close", json!({ "pane": 3 }))]);
        fake.shows(3, nested());
        fake.refuses();
        // Not known, and then the leader for the program itself.
        fake.presses("^uc^^");
        assert_eq!(fake.called(), []);
        let typed: Vec<_> = fake
            .heard()
            .into_iter()
            .map(|(_, _, typed)| typed)
            .collect();
        assert_eq!(typed, ["a ", "", "bc\u{2}", ""]);
        // A click chooses, so the next key is text. On the hints, it does nothing.
        fake.presses("^");
        fake.frame();
        fake.mouse((900.0, 600.0), (900.0, 600.0));
        assert_eq!(fake.called(), []);
        assert!(matches!(
            fake.window.state.hears,
            Hears::Leader(Leader::Waits(_))
        ));
        fake.mouse((100.0, 100.0), (100.0, 100.0));
        fake.called();
        fake.presses("x");
        assert_eq!(fake.called(), []);
        assert_eq!(fake.typed_into(), [1]);
        // So do the cross of a pane, and a tab in the sidebar.
        for (at, called) in [
            ((980.0, 18.0), Some(("pane.close", json!({ "pane": 2 })))),
            ((-100.0, 87.0), None),
        ] {
            fake.presses("^");
            fake.frame();
            fake.mouse(at, at);
            assert_eq!(fake.called(), Vec::from_iter(called));
            fake.presses("x");
            assert_eq!(fake.called(), []);
            assert_eq!(fake.typed_into(), [1]);
        }
    }

    #[test]
    fn a_new_pane_or_tab_gets_the_keys_when_it_is_there() {
        let mut fake = Fake::new(1, nested());
        let with = |id| split(Axis::Row, [(5000, nested()), (5000, pane(id))]);
        fake.called();
        fake.presses("^s");
        let below = json!({ "pane": 1, "direction": "down", "app": "empty" });
        assert_eq!(fake.called(), [("pane.split", below)]);
        fake.shows(1, with(5));
        fake.did(json!({ "pane": 5 }));
        assert_eq!(fake.called(), [("pane.focus", json!({ "pane": 5 }))]);
        fake.presses("a");
        assert_eq!(fake.typed_into(), [5]);
        fake.shows(5, with(5));
        fake.refuses();
        // Whoever clicks elsewhere before it is there, and typed nothing, stays there.
        fake.presses("^s");
        fake.called();
        let other = fake.waits.pop().unwrap();
        fake.mouse((100.0, 100.0), (100.0, 100.0));
        assert_eq!(fake.called(), [("pane.focus", json!({ "pane": 1 }))]);
        fake.shows(5, with(6));
        // The window does not listen for it any more.
        let _ = other.send(Ok(Map::from_iter([("pane".to_owned(), json!(6))])));
        fake.frame();
        assert_eq!(fake.called(), []);

        let tabs = |ids: &[u64]| {
            let tabs = ids.iter().map(|id| tab(*id, &[id + 100])).collect();
            vec![
                project(1, "bar", vec![tab(9, &[109])]),
                project(2, "shop", tabs),
            ]
        };
        let mut fake = Fake::empty();
        fake.has(tabs(&[10, 11]));
        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(11)), None, tx));
        // Around, and not into another project.
        for (keys, shown) in [("^n", 10), ("^p", 11), ("^p", 10)] {
            fake.presses(keys);
            assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(shown))));
        }
        fake.presses("^c");
        let new = json!({ "project": 2, "app": "empty" });
        assert_eq!(fake.called(), [("tab.new", new)]);
        fake.has(tabs(&[10, 11, 12]));
        fake.did(json!({ "tab": 12, "pane": 112 }));
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(12))));
    }

    /// The tab 10 with the panes 1 and 2, and the pane 9 that is hidden. `more`: also in the tab.
    fn shop(more: &[u64], tabs: &[u64]) -> Vec<Project> {
        let panes = [&[1, 2], more].concat();
        let others = tabs.iter().map(|id| tab(*id, &[id + 100]));
        let tabs = std::iter::once(tab(10, &panes)).chain(others).collect();
        let mut shop = project(1, "shop", tabs);
        shop.hidden = hidden(if more.contains(&9) { &[] } else { &[9] });
        vec![shop]
    }

    fn fake_shop() -> Fake {
        let mut fake = Fake::empty();
        fake.has(shop(&[], &[]));
        fake.frame();
        fake.called();
        fake
    }

    #[test]
    fn what_one_types_while_an_action_is_under_way_goes_to_the_pane_that_it_gives_the_keys() {
        let closed = || {
            let mut shop = shop(&[], &[]);
            shop[0].tabs[0] = tab(10, &[2]);
            shop
        };
        for (keys, command, now, result, pane) in [
            ("^v", "pane.split", shop(&[3], &[]), json!({ "pane": 3 }), 3),
            (
                "^c",
                "tab.new",
                shop(&[], &[11]),
                json!({ "tab": 11, "pane": 111 }),
                111,
            ),
            (
                "^x",
                "pane.close",
                closed(),
                json!({ "closed": "ended" }),
                2,
            ),
            ("", "pane.show", shop(&[9], &[]), json!({ "tab": 10 }), 9),
        ] {
            let mut fake = fake_shop();
            fake.presses(keys);
            if keys.is_empty() {
                let back = Choice::BringBack(HERE.on(PaneId(9)));
                fake.window.update(|s, tx| s.pick(back, tx));
            }
            assert_eq!(fake.called()[0].0, command);
            // With a paste, text of an input method, and a second action in it.
            fake.presses("a");
            fake.window.update(|s, tx| {
                s.does(Did::Paste("b".to_owned()), tx);
                on_ime(s, &Ime::Commit("c".to_owned()), tx);
            });
            fake.presses("d ^x");
            fake.frame();
            // The state can come before the answer.
            fake.has(now);
            fake.presses("e");
            assert_eq!(fake.called(), [], "{command}");
            assert!(fake.typed_into().is_empty(), "{command}");
            fake.did(result);
            let called = fake.called();
            assert_eq!(
                called.last().unwrap(),
                &("pane.close", json!({ "pane": pane }))
            );
            let heard = |fake: &mut Fake| {
                let heard = fake.heard().into_iter();
                let heard = heard.filter(|(_, _, typed)| !typed.is_empty());
                heard
                    .map(|(pane, _, typed)| (pane, typed))
                    .collect::<Vec<_>>()
            };
            assert_eq!(heard(&mut fake), [(pane, "abcd ".to_owned())], "{command}");
            // The rest waits for the second one. That fails, so nothing gets it.
            let second = fake.waits.pop().unwrap();
            let _ = second.send(Err(no()));
            fake.frame();
            assert_eq!(heard(&mut fake), [], "{command}");
        }
    }

    #[test]
    fn an_editor_gets_the_keys_as_a_terminal_does_and_space_is_its_own() {
        let mut fake = fake_shop();
        fake.has_editor(shop(&[], &[]), 1);
        let keys = |names: &[&str]| {
            let names = names.iter().map(|name| (*name).to_owned());
            kea_nvim::input::Input::Keys(names.collect())
        };
        fake.presses(" f");
        assert_eq!(fake.editors[0].1.heard(), [keys(&["space"]), keys(&["f"])]);
        // What comes after a split is for the new pane.
        fake.presses("^va");
        fake.frame();
        assert_eq!(fake.editors[0].1.heard(), []);
        fake.has_editor(shop(&[3], &[]), 1);
        fake.did(json!({ "pane": 3 }));
        assert_eq!(fake.typed_into(), [3]);
        assert_eq!(fake.editors[0].1.heard(), []);
        assert_eq!(fake.editors.len(), 1, "it keeps its connection");
    }

    #[test]
    fn only_the_window_in_front_moves_neovim_to_the_pane_with_the_keys() {
        use kea_nvim::input::Input;
        for is_in_front in [true, false] {
            let mut fake = fake_shop();
            fake.has_editor(shop(&[], &[]), 1);
            fake.window.update(|s, _| {
                s.is_in_front = is_in_front;
                s.choose(HERE.on(PaneId(1)));
            });
            // Another pane of this Neovim is the current one.
            fake.editors[0].1.draws(false);
            fake.window.update(|s, tx| {
                poll(s, 0.0, tx);
                poll(s, 0.0, tx);
            });
            let heard = fake.editors[0].1.heard();
            let once = [Input::Keys(Vec::new())];
            assert_eq!(heard, if is_in_front { &once[..] } else { &[] });
            if !is_in_front {
                continue;
            }
            // There and back at once. The picture says all the time that the pane has the keys.
            fake.editors[0].1.draws(true);
            for pane in [2, 1] {
                fake.window.update(|s, tx| {
                    s.choose(HERE.on(PaneId(pane)));
                    poll(s, 0.0, tx);
                });
            }
            assert_eq!(fake.editors[0].1.heard(), once);
        }
    }

    #[test]
    fn neovim_gets_the_clipboard_only_while_its_pane_has_the_keys() {
        for (focus, is_in_front, gets) in [(1, true, true), (2, true, false), (1, false, false)] {
            let mut fake = fake_shop();
            fake.has_editor(shop(&[], &[]), 1);
            fake.window.update(|s, _| {
                s.is_in_front = is_in_front;
                s.choose(HERE.on(PaneId(focus)));
            });
            let mut text = fake.editors[0].1.asks();
            fake.window.update(|s, tx| {
                poll(s, 0.0, tx);
            });
            for asked in fake.window.take_clipboard_read_requests() {
                fake.window
                    .complete_clipboard_read(asked.id, "secret".into());
            }
            // It hears the answer with the next frame.
            fake.frame();
            assert_eq!(text.try_recv().ok().as_deref(), gets.then_some("secret"));
        }
        // The keys went to another pane before the text came.
        let mut fake = fake_shop();
        fake.has_editor(shop(&[], &[]), 1);
        fake.window.update(|s, _| s.choose(HERE.on(PaneId(1))));
        let mut text = fake.editors[0].1.asks();
        fake.window.update(|s, tx| {
            poll(s, 0.0, tx);
        });
        let asked = fake.window.take_clipboard_read_requests();
        assert_eq!(asked.len(), 1);
        fake.window.update(|s, _| s.choose(HERE.on(PaneId(2))));
        for one in asked {
            fake.window.complete_clipboard_read(one.id, "secret".into());
        }
        fake.frame();
        assert!(text.try_recv().is_err());
    }

    #[test]
    fn what_the_mouse_selects_in_a_terminal_is_in_the_clipboard() {
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        fake.frame();
        let pane = fake.window.state.focus().unwrap();
        let Some(What::Terminal(terminal)) = fake.window.state.what(pane) else {
            panic!("no terminal");
        };
        terminal.writes("kea\r\n");
        fake.frame();
        let copied = |fake: &mut Fake| {
            let copy = fake.window.take_copy_request();
            copy.map(|copy| copy.content().text().to_owned())
        };
        // In the first row. A click, and a drag over blanks, select nothing.
        fake.mouse((60.0, 48.0), (60.0, 48.0));
        fake.mouse((300.0, 48.0), (500.0, 48.0));
        assert_eq!(copied(&mut fake), None);
        fake.mouse((300.0, 48.0), (1.0, 48.0));
        assert_eq!(copied(&mut fake).as_deref(), Some("kea"));
        // Beside the text and above it: the room there is a part of the terminal.
        fake.mouse((4.0, 56.0), (300.0, 56.0));
        assert_eq!(copied(&mut fake).as_deref(), Some("kea"));
        fake.mouse((996.0, 46.0), (1.0, 46.0));
        assert_eq!(copied(&mut fake).as_deref(), Some("kea"));
    }

    #[test]
    fn the_mouse_selects_the_row_that_it_is_on_in_a_pane_of_any_height() {
        let two = || split(kea_client::Axis::Column, [(4990, pane(1)), (5010, pane(2))]);
        for (layout, is_zoomed) in [(pane(1), false), (two(), false), (two(), true)] {
            let mut fake = Fake::new(2, layout.clone());
            let id = HERE.on(PaneId(if has(&layout, PaneId(2)) { 2 } else { 1 }));
            if is_zoomed {
                fake.presses("^z");
            }
            let Some(What::Terminal(terminal)) = fake.window.state.what(id) else {
                panic!("no terminal");
            };
            let rows: Vec<_> = (0..24).map(|row| format!("row{row}")).collect();
            terminal.writes(&rows.join("\r\n"));
            fake.frame();
            let (area, _) = fake.window.state.area().unwrap();
            let places = fake.window.state.zoomed(place(&layout, area), area);
            let stands = fake.window.state.stands(&places.panes);
            let stand = stands.iter().find(|one| one.pane.id == id.id).unwrap();
            let (x, first) = (stand.place.x - SIDE, stand.place.y + TITLE);
            let first = first + layout::ROOM[0] + stand.rest;
            let height = cell(fake.window.state.theme.mono).1;
            assert!(stand.rest > 0.0, "a height without a rest shows nothing");
            let mut selects = |y: f32, row: usize| {
                fake.mouse((x + 300.0, y), (x + 1.0, y));
                let copy = fake.window.take_copy_request();
                let text = copy.map(|copy| copy.content().text().to_owned());
                assert_eq!(text, Some(format!("row{row}")), "{y} in {is_zoomed}");
            };
            // From the title on, the room above is for the first row.
            selects(stand.place.y + TITLE + 1.0, 0);
            selects(first + 1.0, 0);
            selects(first + height - 1.0, 0);
            selects(first + height + 1.0, 1);
            // The program has 24 rows, and only the whole tab has room for them.
            if stand.place.h == area.h {
                selects(first + 24.0 * height - 1.0, 23);
                selects(stand.place.y + stand.place.h - 1.0, 23);
            }
        }
    }

    #[test]
    fn a_program_sets_the_clipboard_only_while_its_pane_has_the_keys() {
        for (focus, is_in_front, sets) in [(1, true, true), (2, true, false), (1, false, false)] {
            let mut fake = fake_shop();
            fake.window.update(|s, _| {
                s.is_in_front = is_in_front;
                s.choose(HERE.on(PaneId(focus)));
            });
            let Some(What::Terminal(terminal)) = fake.window.state.what(HERE.on(PaneId(1))) else {
                panic!("no terminal");
            };
            terminal.writes("\x1b]52;c;a2Vh\x07");
            fake.frame();
            // Not later either.
            fake.window.update(|s, _| {
                s.is_in_front = true;
                s.choose(HERE.on(PaneId(1)));
            });
            let before = fake.window.take_copy_request();
            fake.frame();
            assert!(fake.window.take_copy_request().is_none());
            let text = before.map(|copy| copy.content().text().to_owned());
            assert_eq!(text.as_deref(), sets.then_some("kea"));
        }
    }

    /// A program has its own words for what it copies, and two would be noise.
    #[test]
    fn the_window_says_that_it_copied_and_nothing_of_what_a_program_copies() {
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        fake.frame();
        let pane = fake.window.state.focus().unwrap();
        let writes = |fake: &mut Fake, output: &str| {
            let Some(What::Terminal(terminal)) = fake.window.state.what(pane) else {
                panic!("no terminal");
            };
            terminal.writes(output);
            fake.frame();
        };
        let says = |fake: &Fake| {
            let all = fake.window.elements();
            all.iter().any(|one| one.text.as_deref() == Some("Copied"))
        };
        writes(&mut fake, "kea\r\n\x1b]52;c;a2Vh\x07");
        assert!(fake.window.take_copy_request().is_some());
        assert!(!says(&fake));
        fake.mouse((300.0, 48.0), (1.0, 48.0));
        fake.frame();
        assert!(says(&fake));
        fake.waits_for(1.5);
        assert!(!says(&fake));
    }

    /// A wake of a key replaces the one that waits with the same key.
    #[test]
    fn no_two_wakes_have_one_key() {
        let mut keys = HashSet::new();
        let lines = include_str!("window.rs").lines();
        for line in lines.filter(|line| !line.starts_with(' ')) {
            if let Some((_, key)) = line.split_once("= WakeKey::new(") {
                assert!(keys.insert(key), "{line}");
            }
        }
        assert!(keys.len() > 1);
    }

    #[test]
    fn what_a_program_copied_while_the_window_was_hidden_does_not_come_later() {
        let mut fake = fake_shop();
        fake.window.update(|s, tx| {
            s.choose(HERE.on(PaneId(1)));
            s.fronts(false, tx);
        });
        let Some(What::Terminal(terminal)) = fake.window.state.what(HERE.on(PaneId(1))) else {
            panic!("no terminal");
        };
        // No frame comes until the person is back.
        terminal.writes("\x1b]52;c;a2Vh\x07");
        fake.window.update(|s, tx| s.fronts(true, tx));
        fake.frame();
        assert!(fake.window.take_copy_request().is_none());
    }

    #[test]
    fn a_click_comes_after_the_keys_that_were_typed_before_it() {
        let mut fake = fake_shop();
        fake.presses("^va");
        fake.called();
        // On the pane 2, and then text for it.
        fake.mouse((900.0, 300.0), (900.0, 300.0));
        fake.presses("b");
        assert_eq!(fake.called(), []);
        fake.has(shop(&[3], &[]));
        fake.did(json!({ "pane": 3 }));
        let focus = |pane| ("pane.focus", json!({ "pane": pane }));
        assert_eq!(fake.called(), [focus(3), focus(2)]);
        let typed = fake
            .heard()
            .into_iter()
            .map(|(pane, _, typed)| (pane, typed));
        let typed: Vec<_> = typed.filter(|(_, typed)| !typed.is_empty()).collect();
        assert_eq!(typed, [(2, "b".to_owned()), (3, "a".to_owned())]);
    }

    #[test]
    fn kept_keys_go_to_no_other_pane_when_the_action_fails_or_no_answer_comes() {
        let typed = |fake: &mut Fake| {
            let heard = fake.heard();
            heard
                .into_iter()
                .map(|(_, _, typed)| typed)
                .collect::<Vec<_>>()
        };
        let trouble = |fake: &mut Fake| {
            fake.frame();
            let focus = fake.window.state.focus();
            let said = fake.window.state.said(focus).unwrap();
            said.first().map(str::to_owned)
        };
        // The server refuses.
        let mut fake = fake_shop();
        fake.presses("^va");
        fake.refuses();
        assert_eq!(typed(&mut fake), ["", ""]);
        // What the server said of it stays: this does not write over it.
        assert_ne!(trouble(&mut fake).as_deref(), Some(INPUT_DROPPED));
        // The new pane is gone again before the answer.
        fake.presses("^vb");
        fake.called();
        fake.did(json!({ "pane": 77 }));
        assert_eq!(typed(&mut fake), ["", ""]);
        assert_eq!(trouble(&mut fake).as_deref(), Some(INPUT_DROPPED));
        // No answer: the window says that it waits, and then drops them.
        fake.presses("^vc");
        fake.frame();
        assert_eq!(fake.window.state.order.says(), None);
        fake.waits_for(1.0);
        assert!(fake.window.state.order.says().is_some());
        fake.waits_for(5.0);
        assert_eq!(typed(&mut fake), ["", ""]);
        fake.waits_for(3.0);
        assert_eq!(typed(&mut fake), ["", ""]);
        assert_eq!(trouble(&mut fake).as_deref(), Some(INPUT_DROPPED));
        fake.presses("d");
        assert_eq!(typed(&mut fake), ["d", ""]);
        // The connection ends: nobody can get them, and the window says so.
        fake.presses("^ve");
        fake.loses();
        assert_eq!(typed(&mut fake), ["", ""]);
        assert_eq!(trouble(&mut fake).as_deref(), Some(INPUT_DROPPED));
        // What has no room is not kept, and nothing after it.
        fake.presses("^v");
        for _ in 0..1001 {
            fake.presses("f");
        }
        assert_eq!(trouble(&mut fake).as_deref(), Some(INPUT_DROPPED));
        fake.refuses();
        assert_eq!(typed(&mut fake), ["", ""]);
    }

    #[test]
    fn a_hidden_pane_comes_back_from_the_panel_and_gets_the_keys() {
        let mut fake = Fake::empty();
        let projects = |tabs, panes: &[u64]| {
            let mut shop = project(1, "shop", tabs);
            shop.hidden = hidden(panes);
            vec![shop]
        };
        let field = |fake: &mut Fake| {
            let panel = fake
                .window
                .state
                .panel()
                .map(|panel| panel.chosen(false, 0.0));
            panel.flatten()
        };
        fake.has(projects(vec![tab(10, &[1]), tab(11, &[2])], &[3, 4]));
        fake.frame();
        fake.press("hidden-0-1");
        assert_eq!(
            field(&mut fake),
            Some(Choice::BringBack(HERE.on(PaneId(3))))
        );
        fake.called();
        // While it is open, no key goes to the program or to the leader.
        fake.presses("x ");
        assert!(fake.typed_into().is_empty());
        fake.window
            .update(|s, tx| s.pick(Choice::BringBack(HERE.on(PaneId(4))), tx));
        assert_eq!(fake.called(), [("pane.show", json!({ "pane": 4 }))]);
        assert_eq!(field(&mut fake), None);
        // An Enter too much answers nothing in a pane that nobody has seen yet.
        fake.window.update(|s, tx| {
            let key = rune::Key::Enter;
            let mods = rune::Mods::NONE;
            on_key(s, &KeyEvent { key, mods }, tx);
        });
        fake.has(projects(vec![tab(10, &[1]), tab(11, &[2, 4])], &[3]));
        fake.did(json!({ "tab": 11 }));
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(11))));
        assert_eq!(fake.called(), [("pane.focus", json!({ "pane": 4 }))]);
        assert!(fake.typed_into().is_empty());
        fake.presses("a");
        assert_eq!(fake.typed_into(), [4]);
        // A key that closes the panel does not run into the program while it is held.
        fake.window
            .update(|s, tx| s.pick(Choice::Act(Action::Sidebar), tx));
        fake.holds("y");
        assert!(fake.typed_into().is_empty());
        fake.presses("y");
        fake.holds("y");
        assert_eq!(fake.typed_into(), [4]);
        // The leader closes the panel, and a tab that is gone is no choice.
        fake.presses("^f^");
        assert!(fake.window.state.panel().is_none());
        fake.presses("f");
        fake.window
            .update(|s, tx| s.pick(Choice::Show(HERE.on(TabId(99)), None), tx));
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(11))));
    }

    impl Fake {
        /// A key of the system, for the field of the panel too.
        fn system_key(&mut self, key: rune::Key) {
            let mods = rune::Mods::NONE;
            self.window.hooks.on_key_capture = Some(on_key);
            self.window.key(KeyEvent { key, mods });
            self.frame();
        }

        fn writes(&mut self, text: &str) {
            for c in text.chars() {
                self.system_key(rune::Key::Text(c.to_string()));
            }
        }

        /// The server lists these folders.
        fn lists(&mut self, folder: &str, names: &[&str]) {
            let rows = names.iter().map(
                |name| json!({ "text": name, "marks": [], "file": format!("{folder}/{name}") }),
            );
            let rows: Vec<_> = rows.collect();
            self.did(json!({ "folder": folder, "rows": rows, "cut": false }));
        }

        fn in_field(&self) -> Option<String> {
            match &self.window.state.hears {
                Hears::Panel(panel) => Some(panel.field_text().to_owned()),
                Hears::Leader(_)
                | Hears::Name(_)
                | Hears::Comment(_)
                | Hears::Field(..)
                | Hears::Filter(_)
                | Hears::NewProject(_)
                | Hears::Closing(_)
                | Hears::Gallery(_) => None,
            }
        }
    }

    fn asks_for(folder: &str) -> Vec<(&'static str, Value)> {
        vec![("pick.folders", json!({ "folder": folder, "all": true }))]
    }

    fn opens(folder: &str) -> Vec<(&'static str, Value)> {
        vec![("project.open", json!({ "folder": folder }))]
    }

    #[test]
    fn a_folder_opens_from_the_empty_window_and_the_next_letter_is_for_its_pane() {
        use rune::Key::{Enter, Tab};
        let mut fake = Fake::empty();
        fake.has(vec![]);
        fake.window.update(|s, tx| s.open_folder(HERE, tx));
        assert_eq!(fake.called(), asks_for("~/"));
        fake.lists("/me", &[".git", "code", "music"]);
        fake.writes("co");
        fake.system_key(Tab);
        assert_eq!(fake.in_field().unwrap(), "~/code/");
        assert_eq!(fake.called(), asks_for("~/code/"));
        // Faster than the server: only the very folder that one typed opens then.
        fake.writes("shop");
        fake.system_key(Enter);
        assert_eq!(fake.called(), []);
        fake.lists("/me/code", &["shop", "shop-api"]);
        assert_eq!(fake.called(), opens("/me/code/shop"));
        // The panel stays until it is there.
        assert!(fake.in_field().is_some());
        fake.writes("t");
        assert_eq!(fake.in_field().unwrap(), "~/code/shop");
        fake.has_empty(vec![project(1, "shop", vec![tab(10, &[1])])], &[1]);
        fake.did(json!({ "project": 1, "tab": 10 }));
        assert_eq!(fake.in_field(), None);
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(10))));
        let (command, args) = fake.called().remove(0);
        assert_eq!((command, &args["pane"]), ("pane.start", &json!(1)));
    }

    #[test]
    fn a_list_hears_the_keys_of_the_file_and_enter_and_the_arrows_always() {
        use rune::Key::{Command, Down, Enter, Escape, Tab, Up};
        let table =
            "'ctrl+j' = 'next'\n'ctrl+k' = 'previous'\n'ctrl+d' = 'page-down'\n'ctrl+u' = 'page-up'
            'ctrl+o' = 'look-into'\n'ctrl+y' = 'take'\n'ctrl+q' = 'close'\n'j' = 'close'";
        let file = format!("leader_anywhere = 'ctrl+b'\n[list_keys]\n{table}");
        // Which folder opens after these keys.
        let after = |keys: &[(rune::Key, bool)]| {
            let mut fake = Fake::empty();
            fake.window.state.take_keys(Ok(Keys::read(&file).unwrap()));
            fake.has(vec![]);
            fake.window.update(|s, tx| s.open_folder(HERE, tx));
            fake.lists("/me", &["a", "b", "c"]);
            fake.called();
            for (key, ctrl) in keys {
                let mods = rune::Mods {
                    ctrl: *ctrl,
                    ..rune::Mods::NONE
                };
                fake.window.key(KeyEvent {
                    key: key.clone(),
                    mods,
                });
                fake.frame();
            }
            let folder = |(_, args): &(&str, Value)| args["folder"].as_str().unwrap().to_owned();
            (fake.called().first().map(folder), fake.in_field())
        };
        let ctrl = |c| (Command(c), true);
        let enter = (Enter, false);
        let opens = |keys: &[(rune::Key, bool)]| after(keys).0.unwrap();
        assert_eq!(opens(&[ctrl('j'), ctrl('j'), enter.clone()]), "/me/b");
        assert_eq!(
            opens(&[ctrl('j'), ctrl('j'), ctrl('k'), ctrl('y')]),
            "/me/a"
        );
        assert_eq!(opens(&[ctrl('d'), enter.clone()]), "/me/c");
        assert_eq!(opens(&[ctrl('d'), ctrl('u'), enter.clone()]), "/me");
        assert_eq!(after(&[ctrl('j'), ctrl('o')]).1.unwrap(), "~/a/");
        assert_eq!(after(&[ctrl('q')]).1, None);
        // The field takes a letter, and the keys from before do nothing.
        assert_eq!(
            after(&[(rune::Key::Text("j".into()), false)]).1.unwrap(),
            "~/j"
        );
        assert_eq!(
            opens(&[
                ctrl('n'),
                (Tab, false),
                (rune::Key::PageDown, false),
                enter.clone()
            ]),
            "/me"
        );
        assert_eq!(
            opens(&[(Down, false), (Down, false), (Up, false), enter]),
            "/me/a"
        );
        assert_eq!(after(&[(Escape, false)]).1, None);
    }

    #[test]
    fn what_one_typed_stays_when_a_folder_does_not_open() {
        use rune::Key::{Backspace, Enter};
        let mut fake = Fake::empty();
        fake.has(vec![]);
        fake.window.update(|s, tx| s.open_folder(HERE, tx));
        fake.lists("/me", &["code", "old"]);
        // Nobody saw the rows yet, and the name is another one.
        fake.writes("code/sh");
        fake.system_key(Enter);
        fake.lists("/me/code", &["shop"]);
        assert_eq!(fake.called(), []);
        fake.system_key(Enter);
        assert_eq!(fake.called(), opens("/me/code/shop"));
        fake.refuses();
        assert_eq!(fake.in_field().unwrap(), "~/code/sh");
        // Once more.
        fake.system_key(Enter);
        assert_eq!(fake.called(), opens("/me/code/shop"));
        fake.loses();
        // A folder that is not there opens nothing, and the one before it shows again.
        fake.writes("/");
        assert_eq!(fake.called(), asks_for("~/code/sh/"));
        fake.refuses();
        fake.system_key(Enter);
        assert_eq!(fake.called(), []);
        fake.system_key(Backspace);
        assert_eq!(fake.called(), []);
        fake.system_key(Enter);
        assert_eq!(fake.called(), opens("/me/code/shop"));
    }

    #[test]
    fn the_box_of_a_new_project_keeps_the_words_and_makes_it_with_a_tab() {
        use rune::Key::{Enter, Escape, Tab};
        let mut fake = Fake::empty();
        fake.has(vec![]);
        fake.called();
        // Enter in the empty window.
        fake.system_key(Enter);
        fake.writes("shop");
        fake.system_key(Tab);
        fake.writes("socks");
        // Nothing of it goes elsewhere, and Escape keeps it.
        fake.system_key(Escape);
        assert_eq!(fake.called(), []);
        fake.system_key(Enter);
        fake.system_key(Enter);
        let args = json!({ "name": "shop", "goal": "socks", "agent": "claude" });
        assert_eq!(fake.called(), [("project.new", args.clone())]);
        // Refused for a folder: the box stays with all that was written, and the keys go there. "Local" is one
        // further, and "Create project" four further than that.
        fake.refuses();
        fake.system_key(Tab);
        fake.system_key(rune::Key::Text(" ".into()));
        fake.system_key(Tab);
        for _ in 0..4 {
            fake.system_key(Tab);
        }
        fake.system_key(Enter);
        let args = json!({ "name": "shop", "goal": "socks", "local": true, "agent": "claude" });
        assert_eq!(fake.called(), [("project.new", args)]);
        // The server made the tab with the agent.
        fake.did(json!({ "project": 1, "notes_folder": "/me/kea/shop", "tab": 10, "pane": 3 }));
        assert_eq!(fake.called(), []);
    }

    #[test]
    fn a_box_with_only_a_name_sends_only_that_and_can_be_left_while_it_waits() {
        use rune::Key::{Enter, Escape};
        let mut fake = Fake::empty();
        fake.has(vec![]);
        fake.called();
        fake.system_key(Enter);
        fake.writes("shop");
        fake.system_key(Enter);
        let args = json!({ "name": "shop", "agent": "claude" });
        assert_eq!(fake.called(), [("project.new", args)]);
        fake.system_key(Escape);
        assert!(matches!(fake.window.state.hears, Hears::Leader(_)));
    }

    #[test]
    fn the_box_starts_the_agent_with_the_model_and_its_pane_says_when_that_failed() {
        use rune::Key::{Enter, Left, Right, Tab};
        let mut fake = Fake::empty();
        fake.has(vec![]);
        fake.called();
        fake.system_key(Enter);
        fake.writes("shop");
        // Past the goal, the row that adds a folder, and "Local". Beyond the first and the last value is nothing.
        for key in [Tab, Tab, Tab, Tab, Left, Tab, Left, Right, Right] {
            fake.system_key(key);
        }
        fake.system_key(Enter);
        let args = json!({ "name": "shop", "agent": "claude", "model": "sonnet" });
        assert_eq!(fake.called(), [("project.new", args)]);
        fake.refuses();
        // Pi has a field. A letter there is no key of the box, and each agent keeps its own model.
        // The refusal is about a folder, so the keys are two before the agent.
        fake.system_key(Tab);
        fake.system_key(Tab);
        fake.system_key(Right);
        fake.system_key(Tab);
        fake.writes("openai/o");
        fake.system_key(Enter);
        let args = json!({ "name": "shop", "agent": "pi", "model": "openai/o" });
        assert_eq!(fake.called(), [("project.new", args)]);
        // The project is there, and its pane is empty.
        fake.has_empty(vec![project(1, "shop", vec![tab(10, &[3])])], &[3]);
        fake.did(json!({
            "project": 1, "notes_folder": "/me/kea/shop", "tab": 10, "pane": 3,
            "agent_failed": "missing", "why": "'pi' was not found",
        }));
        assert_eq!(fake.called(), []);
        let says = fake.window.state.empty.as_ref().unwrap().does.says(None);
        let [choice::Says::Wrong(says)] = &says[..] else {
            panic!("it says nothing")
        };
        assert_eq!(says, "'pi' was not found on this machine.");
        // The next box begins with that choice, and one without a project changes nothing.
        let next = |fake: &mut Fake, keys: &[rune::Key]| {
            fake.window.update(|s, tx| s.new_project(HERE, tx));
            fake.writes("socks");
            for key in keys {
                fake.system_key(key.clone());
            }
            fake.system_key(Enter);
            let args = fake.called().remove(0).1;
            fake.refuses();
            fake.window.state.hears = Hears::Leader(Leader::Ended);
            args
        };
        let pi = json!({ "name": "socks", "agent": "pi", "model": "openai/o" });
        assert_eq!(next(&mut fake, &[]), pi);
        let claude = json!({ "name": "socks", "agent": "claude" });
        assert_eq!(next(&mut fake, &[Tab, Tab, Tab, Tab, Left]), claude);
        assert_eq!(next(&mut fake, &[]), pi);
        // As after a restart, from a file with a word that is gone.
        let gone = "[new_project]\nagent = 'gone'\nclaude_model = 'gone'\npi_model = 'gone'";
        let profile = Profile::choose(Some("no-such-window".into())).unwrap();
        fake.window.state.settings.now = Settings::read(gone, &profile).unwrap();
        assert_eq!(next(&mut fake, &[]), claude);
    }

    #[test]
    fn an_older_kea_makes_no_project_without_an_agent() {
        use rune::Key::Enter;
        let mut fake = Fake::empty();
        fake.has(vec![]);
        let old = json!([{ "name": "project.new", "about": "", "result": [], "args": [
            { "name": "name", "about": "", "type": "text", "optional": false },
        ]}]);
        let old = serde_json::from_value(old).unwrap();
        fake.window.state.machines[0].link.commands = watch::channel(Some(Arc::new(old))).1;
        fake.called();
        fake.system_key(Enter);
        fake.writes("shop");
        fake.system_key(Enter);
        assert_eq!(fake.called(), []);
    }

    #[test]
    fn a_new_project_of_the_other_machine_comes_from_the_panel() {
        use rune::Key::{Down, Enter};
        let mut fake = Fake::two();
        fake.called();
        fake.window.update(|s, _| s.find(Lists::Everything));
        fake.writes("new project");
        fake.system_key(Down);
        fake.system_key(Enter);
        fake.writes("garden");
        fake.system_key(Enter);
        assert_eq!(fake.called(), []);
        assert_eq!(fake.other_called().1, ["project.new"]);
    }

    #[test]
    fn with_the_mouse_a_folder_opens_too_and_on_its_own_machine() {
        let mut fake = Fake::two();
        fake.called();
        fake.window
            .update(|s, tx| s.pick(Choice::Folders(At(1)), tx));
        assert_eq!(fake.other_called().1, ["pick.folders"]);
        let rows = json!([{ "text": "web", "marks": [], "file": "/far/web" }]);
        fake.did(json!({ "folder": "/far", "rows": rows, "cut": false }));
        // The second row looks into the folder, and the first one opens it.
        let row = |nth: f32| {
            let y = 82.0 + panel::FIELD + (nth + 0.5) * panel::LINE_HEIGHT;
            (500.0 - SIDE / 2.0, y)
        };
        fake.mouse(row(1.0), row(1.0));
        assert_eq!(fake.in_field().unwrap(), "~/web/");
        assert_eq!(fake.other_called().1, ["pick.folders"]);
        fake.did(json!({ "folder": "/far/web", "rows": [], "cut": false }));
        fake.mouse(row(0.0), row(0.0));
        assert_eq!(fake.other_called().1, ["project.open"]);
        assert_eq!(fake.called(), []);
    }

    #[test]
    fn zoom_lasts_until_the_keys_go_to_another_pane() {
        let (one, two) = (Some(HERE.on(PaneId(1))), Some(HERE.on(PaneId(2))));
        let on = Zoom::Off.turn(one, 2);
        assert_eq!(on, Zoom::On(HERE.on(PaneId(1))));
        assert_eq!(on.turn(one, 2), Zoom::Off);
        assert_eq!(on.after(one, 3), on);
        assert_eq!(on.after(two, 3), Zoom::Off);
        // An only pane fills the tab already.
        assert_eq!(on.after(one, 1), Zoom::Off);
        assert_eq!(Zoom::Off.turn(one, 1), Zoom::Off);
        assert_eq!(Zoom::Off.turn(None, 0), Zoom::Off);
    }

    #[test]
    fn a_zoomed_pane_gets_the_whole_space_and_the_others_keep_their_size() {
        let mut fake = Fake::new(1, nested());
        let sizes = |fake: &mut Fake| {
            let heard = fake.heard().into_iter();
            heard.map(|(_, size, _)| size).collect::<Vec<_>>()
        };
        let before = sizes(&mut fake);
        fake.presses("^z");
        let zoomed = sizes(&mut fake);
        assert!(zoomed[0].0 > before[0].0);
        assert_eq!(zoomed[1..], before[1..]);
        // Without the sidebar, there is more room.
        fake.presses("^b");
        assert!(sizes(&mut fake)[0].0 > zoomed[0].0);
        fake.presses("^b");
        // The panes behind it are still where they were.
        fake.called();
        fake.presses("^l");
        assert_eq!(fake.called(), [("pane.focus", json!({ "pane": 3 }))]);
        assert_eq!(sizes(&mut fake), before);
    }

    #[test]
    fn each_tab_keeps_its_own_zoom() {
        let mut fake = Fake::empty();
        let tabs = |first: Tab| vec![project(1, "shop", vec![first, tab(11, &[3, 4])])];
        fake.has(tabs(tab(10, &[1, 2])));
        fake.frame();
        let zoomed = |fake: &Fake| fake.window.state.zoom();
        fake.presses("^z^n");
        assert_eq!(zoomed(&fake), Zoom::Off);
        fake.presses("^z");
        assert_eq!(zoomed(&fake), Zoom::On(HERE.on(PaneId(3))));
        fake.presses("^n");
        assert_eq!(zoomed(&fake), Zoom::On(HERE.on(PaneId(1))));
        // It ends in one tab only.
        fake.presses("^z^n");
        assert_eq!(zoomed(&fake), Zoom::On(HERE.on(PaneId(3))));
        // While nobody looks, the keys of the other tab go to another pane.
        fake.presses("^n^z^n");
        let mut moved = tab(10, &[1, 2]);
        moved.focus = Some(PaneId(2));
        fake.has(tabs(moved));
        fake.presses("^n");
        assert_eq!(zoomed(&fake), Zoom::Off);
    }

    #[test]
    fn new_keys_work_at_once_also_in_the_panel() {
        let mut fake = Fake::new(1, nested());
        let text =
            "leader_anywhere = 'ctrl+b'\n[leader_map]\n'g g' = 'pane.close'\n'f' = 'panel.open'";
        let file = |more: &str| Ok(Keys::read(&format!("{text}\n{more}")).unwrap());
        fake.presses("^");
        fake.window.state.take_keys(file(""));
        fake.called();
        fake.presses("gg");
        assert_eq!(fake.called(), [("pane.close", json!({ "pane": 1 }))]);
        fake.refuses();
        // In the panel, a shortcut comes before the field, and other keys are for the field.
        fake.presses("^f");
        let direct = "[shortcuts]\n'ctrl+b' = 'pane.close'";
        let file = |leader| Keys::read(&format!("leader_anywhere = '{leader}'\n{direct}"));
        fake.window.state.take_keys(Ok(file("ctrl+a").unwrap()));
        fake.presses("x");
        assert!(fake.window.state.panel().is_some());
        assert_eq!(fake.called(), []);
        fake.presses("^");
        assert!(fake.window.state.panel().is_none());
        assert_eq!(fake.called(), [("pane.close", json!({ "pane": 1 }))]);
    }

    /// As a server says them.
    fn some_commands() -> Vec<kea_client::Command> {
        let field = |name, kind: Value, optional| json!({ "name": name, "about": "", "type": kind, "optional": optional });
        let command =
            |name, args: Value| json!({ "name": name, "about": "", "args": args, "result": [] });
        let pane = || field("pane", json!("pane"), false);
        serde_json::from_value(json!([
            command(
                "pane.rename",
                json!([pane(), field("name", json!("text"), false)])
            ),
            command("pane.focus", json!([pane()])),
            command("pane.close", json!([pane()])),
            command(
                "pane.edit",
                json!([
                    field("file", json!("path"), false),
                    field("beside", json!("pane"), true)
                ])
            ),
        ]))
        .unwrap()
    }

    #[test]
    fn a_key_calls_a_command_of_the_server_or_a_program_for_the_pane_with_the_keys() {
        let mut fake = Fake::two();
        fake.called();
        let file = "leader_anywhere = 'ctrl+b'\n[leader_map]\n'r' = 'pane rename \"my server\"'\n'e' = 'pane edit src/a.rs'\n'u' = 'pane edit ../a.rs'
            't' = { program = ['npm', 'test'] }\n'd' = { program = ['a b'], side = 'down' }\n'w' = 'pane renam x'\n'z' = 'pane.zoom'";
        fake.window.state.take_keys(Ok(Keys::read(file).unwrap()));
        // Nobody knows the commands yet.
        assert_eq!(fake.window.state.trouble(), None);
        let (tell, commands) = watch::channel(None);
        fake.window.state.machines[0].link.commands = commands.clone();
        fake.window.state.machines[1].link.commands = commands;
        tell.send_replace(Some(Arc::new(some_commands())));
        fake.frame();
        let says = fake.window.state.trouble().unwrap();
        assert!(
            says.contains("line 8: Kea has no command 'pane renam x'"),
            "{says}"
        );
        let pane = fake.window.state.focus().unwrap();
        fake.presses("^r");
        let args = json!({ "pane": pane.id.0, "name": "my server" });
        assert_eq!(fake.called(), [("pane.rename", args)]);
        let folder = fake.window.state.shown_pane(pane).unwrap().folder.clone();
        fake.presses("^e");
        let folder = PathBuf::from(OsString::from(folder)).join("src/a.rs");
        assert_eq!(fake.called(), [("pane.edit", json!({ "file": folder }))]);
        fake.presses("^t");
        let split = |side, program: Value| json!({ "pane": pane.id.0, "direction": side, "program": program });
        assert_eq!(
            fake.called(),
            [("pane.split", split("right", json!(["npm", "test"])))]
        );
        fake.refuses();
        // On another machine, its own server does it.
        fake.window.update(|s, tx| s.click(PC, None, tx));
        fake.other_called();
        fake.presses("^r^d");
        assert_eq!(fake.other_called().1, ["pane.rename", "pane.split"]);
        assert!(
            fake.called()
                .iter()
                .all(|(name, _)| !name.starts_with("pane.re"))
        );
    }

    /// The key of a project of `mac` (`a`) or `pc` (`b`).
    fn key_of(machine: char, id: u64) -> ProjectKey {
        let machine = String::from(machine).repeat(32).try_into().unwrap();
        ProjectKey::local(&machine, ProjectId(id))
    }

    /// Two projects here, and one on another machine.
    fn three_projects() -> Fake {
        let mut fake = Fake::with(2);
        let machine = |id: char| Some(String::from(id).repeat(32).try_into().unwrap());
        let one = |id, name| project(id, name, vec![tab(id * 10, &[id * 10 + 1])]);
        fake.server.send_replace(Server::Known(Arc::new(Work {
            machine: machine('a'),
            projects: vec![one(1, "shop"), one(2, "site")],
            ..Work::default()
        })));
        fake.other_is(Server::Known(Arc::new(Work {
            machine: machine('b'),
            projects: vec![one(1, "bar")],
            ..Work::default()
        })));
        fake.frame();
        fake.called();
        fake
    }

    /// The middle of what has this key.
    fn middle(fake: &Fake, key: &str) -> (f32, f32) {
        let all = fake.window.elements();
        let one = all.iter().find(|one| one.key.as_deref() == Some(key));
        let [x, y, w, h] = one.unwrap_or_else(|| panic!("no {key}")).rect;
        (x + w / 2.0, y + h / 2.0)
    }

    fn order_is(fake: &mut Fake, order: Vec<ProjectKey>) {
        let work = fake.window.state.machines[0].server.now().unwrap();
        let work = Work {
            order,
            ..Work::clone(work)
        };
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.frame();
    }

    fn keys(fake: &Fake) -> Vec<ProjectKey> {
        let places = fake.window.state.project_places().into_iter();
        places.map(|(_, key)| key).collect()
    }

    fn bottom_is(fake: &mut Fake, bottom: Vec<ProjectKey>) {
        let work = fake.window.state.machines[0].server.now().unwrap();
        let work = Work {
            bottom,
            ..Work::clone(work)
        };
        fake.server.send_replace(Server::Known(Arc::new(work)));
        // Until the projects are in their places.
        fake.waits_for(1.0);
    }

    fn folds(fake: &mut Fake, folded: Vec<ProjectKey>) {
        let work = fake.window.state.machines[0].server.now().unwrap();
        let work = Work {
            folded,
            ..Work::clone(work)
        };
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.frame();
    }

    fn drag(fake: &mut Fake, from: &str, to: (f32, f32)) {
        let from = middle(fake, from);
        fake.window.pointer_move(from.0, from.1);
        fake.frame();
        fake.window.pointer_down(from.0, from.1);
        fake.frame();
        fake.window.pointer_move(to.0, to.1);
        fake.frame();
        fake.frame();
    }

    fn release(fake: &mut Fake, at: (f32, f32)) {
        fake.window.pointer_up(at.0, at.1);
        fake.frame();
        fake.frame();
    }

    fn moves(fake: &mut Fake) -> Vec<Value> {
        let called = fake.called().into_iter();
        let moves = called.filter(|(name, _)| *name == "project.move");
        moves.map(|(_, args)| args).collect()
    }

    #[test]
    fn a_dragged_project_lands_at_the_line_and_a_click_still_folds() {
        let mut fake = three_projects();
        let (shop, site, bar) = (key_of('a', 1), key_of('a', 2), key_of('b', 1));
        let has_line = |fake: &Fake| {
            let all = fake.window.elements();
            all.iter().any(|one| one.key.as_deref() == Some("landing"))
        };

        // The last one goes above the first one, on the other machine or not.
        let top = middle(&fake, "project-0-1");
        drag(&mut fake, "project-1-1", top);
        assert_eq!(
            fake.window.state.landing,
            Some((bar.clone(), Landing::Before(shop.clone())))
        );
        assert!(has_line(&fake));
        release(&mut fake, top);
        let all = json!([shop, site, bar]);
        let args = json!({ "project": bar, "before": shop, "among": all });
        assert_eq!(moves(&mut fake), [args]);
        assert!(!has_line(&fake));

        // Into the empty room below them, that is the end.
        let below = (100.0, 500.0);
        drag(&mut fake, "project-0-1", below);
        release(&mut fake, below);
        let args = json!({ "project": shop, "after": bar, "among": all });
        assert_eq!(moves(&mut fake), std::slice::from_ref(&args));

        // The desktop takes the keys for a moment when the button comes up, and Rune ends the drag.
        drag(&mut fake, "project-0-1", below);
        for (away, is_drop) in [(0.01, true), (1.0, false)] {
            fake.window.state.landing = Some((shop.clone(), Landing::After(bar.clone())));
            fake.window.state.keeps_drag(false, 5.0);
            fake.window.state.keeps_drag(true, 5.0 + away);
            assert_eq!(moves(&mut fake) == std::slice::from_ref(&args), is_drop);
        }
        fake.system_key(rune::Key::Escape);
        fake.frame();
        release(&mut fake, below);

        // Where it is already, beside the sidebar, and after Escape nothing moves, and nothing folds.
        let own = middle(&fake, "tab-0-10");
        for to in [own, (SIDE + 300.0, 300.0)] {
            drag(&mut fake, "project-0-1", to);
            assert!(!has_line(&fake));
            release(&mut fake, to);
        }
        drag(&mut fake, "project-0-1", below);
        fake.system_key(rune::Key::Escape);
        fake.frame();
        assert!(!has_line(&fake));
        release(&mut fake, below);
        assert_eq!(moves(&mut fake), [] as [Value; 0]);

        // Two points are no drag.
        let is_open = |fake: &Fake| {
            let all = fake.window.elements();
            all.iter().any(|one| one.key.as_deref() == Some("tab-0-10"))
        };
        assert!(is_open(&fake));
        let near = (top.0 + 2.0, top.1);
        drag(&mut fake, "project-0-1", near);
        assert!(is_open(&fake));
        release(&mut fake, near);
        // The server keeps it, so a new window has it too.
        let args = json!({ "project": shop, "among": all });
        assert_eq!(fake.called(), [("project.fold", args)]);
        folds(&mut fake, vec![shop.clone()]);
        assert!(!is_open(&fake));
        fake.press("project-0-1");
        let args = json!({ "project": shop, "off": true, "among": all });
        assert_eq!(fake.called(), [("project.fold", args)]);
        folds(&mut fake, Vec::new());
        assert!(is_open(&fake));
        assert_eq!(moves(&mut fake), [] as [Value; 0]);

        // What has a press of its own is no handle, and it still works after a drag.
        let names = |fake: &mut Fake| -> Vec<_> {
            let called = fake.called().into_iter();
            called.map(|(name, _)| name).collect()
        };
        drag(&mut fake, "close-project-0-1", below);
        assert!(!has_line(&fake));
        release(&mut fake, below);
        assert!(names(&mut fake).is_empty());
        fake.press("close-project-0-1");
        assert_eq!(names(&mut fake), ["project.remove"]);
        // The next one waits for this.
        fake.did(json!({}));
        drag(&mut fake, "new-tab-0-1", below);
        assert!(!has_line(&fake));
        release(&mut fake, below);
        assert_eq!(names(&mut fake), ["tab.new"]);
    }

    #[test]
    fn a_project_at_the_bottom_is_one_row_that_opens_until_the_person_goes_elsewhere() {
        let mut fake = three_projects();
        let (shop, site) = (key_of('a', 1), key_of('a', 2));
        let has = |fake: &Fake, key: &str| {
            let all = fake.window.elements();
            all.iter().any(|one| one.key.as_deref() == Some(key))
        };
        // Also the one in front is one row from then on, and its pane stays.
        assert!(has(&fake, "tab-0-10"));
        bottom_is(&mut fake, vec![shop.clone(), site.clone()]);
        assert_eq!(fake.window.state.at(), Some(HERE.on(TabId(10))));
        assert!(!has(&fake, "tab-0-10") && !has(&fake, "tab-0-20"));
        // The last one stands on the foot, whatever is above.
        let y = |fake: &Fake, key: &str| middle(fake, key).1;
        let place = y(&fake, "project-0-2");
        assert!(y(&fake, "project-1-1") < 100.0 && place > 580.0);
        folds(&mut fake, vec![key_of('b', 1)]);
        assert_eq!(y(&fake, "project-0-2"), place);

        // One is open at a time, and a second click folds it.
        fake.press("project-0-1");
        assert!(has(&fake, "tab-0-10"));
        fake.press("project-0-2");
        assert!(has(&fake, "tab-0-20") && !has(&fake, "tab-0-10"));
        fake.press("project-0-2");
        assert!(!has(&fake, "tab-0-20"));

        // It stays open while the person is in it, however they came there.
        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(20)), None, tx));
        fake.frame();
        assert!(has(&fake, "tab-0-20"));
        fake.window.update(|s, tx| s.click(PC, None, tx));
        fake.frame();
        assert!(!has(&fake, "tab-0-20"));

        // One that left and comes back is one row.
        fake.press("project-0-2");
        bottom_is(&mut fake, vec![shop.clone()]);
        assert!(has(&fake, "tab-0-20"));
        bottom_is(&mut fake, vec![shop, site]);
        assert!(!has(&fake, "tab-0-20"));
    }

    #[test]
    fn a_project_is_dragged_to_the_bottom_and_up_again() {
        let mut fake = three_projects();
        let (shop, site, bar) = (key_of('a', 1), key_of('a', 2), key_of('b', 1));
        let all = json!([shop, site, bar]);
        // Nothing is there yet: the foot takes it.
        let foot = (100.0, 640.0);
        drag(&mut fake, "project-0-1", foot);
        assert_eq!(
            fake.window.state.landing,
            Some((shop.clone(), Landing::Into(Section::Bottom)))
        );
        release(&mut fake, foot);
        let args = json!({ "project": shop, "bottom": true, "among": all });
        assert_eq!(moves(&mut fake), [args]);

        bottom_is(&mut fake, vec![shop.clone()]);
        let all = json!([site, bar, shop]);
        // Below the one that is there, and above it.
        drag(&mut fake, "project-0-2", foot);
        release(&mut fake, foot);
        let args = json!({ "project": site, "after": shop, "among": all });
        assert_eq!(moves(&mut fake), [args]);
        let (x, y) = middle(&fake, "project-0-1");
        drag(&mut fake, "project-0-2", (x, y - 6.0));
        release(&mut fake, (x, y - 6.0));
        let args = json!({ "project": site, "before": shop, "among": all });
        assert_eq!(moves(&mut fake), [args]);

        // Up again, to its place in the list.
        let (x, y) = middle(&fake, "project-0-2");
        drag(&mut fake, "project-0-1", (x, y - 6.0));
        release(&mut fake, (x, y - 6.0));
        let args = json!({ "project": shop, "before": site, "among": all });
        assert_eq!(moves(&mut fake), [args]);

        // The list can be empty.
        bottom_is(&mut fake, vec![shop.clone(), site.clone(), bar.clone()]);
        let empty = (100.0, 200.0);
        drag(&mut fake, "project-0-1", empty);
        release(&mut fake, empty);
        let args = json!({ "project": shop, "top": true, "among": [shop, site, bar] });
        assert_eq!(moves(&mut fake), [args]);
    }

    fn area(fake: &Fake, key: &str) -> [f32; 4] {
        let all = fake.window.elements();
        let one = all.iter().find(|one| one.key.as_deref() == Some(key));
        one.unwrap().rect
    }

    fn top_is(fake: &mut Fake, top: Vec<ProjectKey>) {
        let work = fake.window.state.machines[0].server.now().unwrap();
        let work = Work {
            top,
            ..Work::clone(work)
        };
        fake.server.send_replace(Server::Known(Arc::new(work)));
        // Until the projects are in their places.
        fake.waits_for(1.0);
    }

    #[test]
    fn a_project_is_fixed_to_the_top_and_no_other_one_goes_above_it() {
        let mut fake = three_projects();
        let (shop, site, bar) = (key_of('a', 1), key_of('a', 2), key_of('b', 1));
        let all = json!([shop, site, bar]);
        // Nothing is there yet: the header takes it.
        let header = (120.0, 20.0);
        drag(&mut fake, "project-0-2", header);
        assert_eq!(
            fake.window.state.landing,
            Some((site.clone(), Landing::Into(Section::Top)))
        );
        release(&mut fake, header);
        let args = json!({ "project": site, "fixed_top": true, "among": all });
        assert_eq!(moves(&mut fake), [args]);

        top_is(&mut fake, vec![site.clone()]);
        assert_eq!(keys(&fake), [site.clone(), shop.clone(), bar.clone()]);
        let all = json!([site, shop, bar]);
        let y = |fake: &Fake, key: &str| middle(fake, key).1;
        assert!(y(&fake, "project-0-2") < y(&fake, "project-0-1"));
        // It folds as those of the list.
        folds(&mut fake, vec![site.clone()]);
        fake.press("project-0-2");
        let args = json!({ "project": site, "off": true, "among": all });
        assert_eq!(fake.called(), [("project.fold", args)]);

        // Its own command brings it back, and up and down stay among those that are fixed.
        let mut acts = |action: Action| {
            let tab = HERE.on(TabId(20));
            fake.window.update(|s, tx| s.click(tab, None, tx));
            fake.window.update(|s, tx| s.act(action, tx));
            moves(&mut fake)
        };
        assert!(acts(Action::ProjectUp).is_empty() && acts(Action::ProjectDown).is_empty());
        let back = json!({ "project": site, "top": true, "among": all });
        assert_eq!(acts(Action::ProjectTop), [back]);
        let down = json!({ "project": site, "bottom": true, "among": all });
        assert_eq!(acts(Action::ProjectBottom), [down]);

        // Down again, to a place in the list.
        let (x, y) = middle(&fake, "project-1-1");
        drag(&mut fake, "project-0-2", (x, y - 6.0));
        release(&mut fake, (x, y - 6.0));
        let args = json!({ "project": site, "before": bar, "among": all });
        assert_eq!(moves(&mut fake), [args]);
    }

    #[test]
    fn a_long_project_at_the_top_leaves_room_for_the_list() {
        let mut fake = Fake::empty();
        let machine = String::from('a').repeat(32).try_into().unwrap();
        let one = |id: u64| {
            let tabs = (0..20).map(|n| tab(id * 100 + n, &[id * 1000 + n]));
            project(id, &format!("p{id}"), tabs.collect())
        };
        fake.server.send_replace(Server::Known(Arc::new(Work {
            machine: Some(machine),
            projects: (1..=2).map(one).collect(),
            top: vec![key_of('a', 1)],
            ..Work::default()
        })));
        fake.waits_for(1.0);
        let ([_, y, _, h], [_, top, _, high]) = (area(&fake, "top"), area(&fake, "projects"));
        assert!(y + h <= top && high > 200.0, "{y} {h} {top} {high}");
    }

    #[test]
    fn a_key_opens_the_orchestrator_of_a_project_by_its_name() {
        let mut fake = three_projects();
        let file = "leader_anywhere = 'ctrl+b'\n[leader_map]\n'1' = 'project.orchestrator project=site'\n\
                    '2' = 'project.orchestrator project=nope'";
        fake.window.state.take_keys(Ok(Keys::read(file).unwrap()));
        let work = fake.window.state.machines[0].server.now().unwrap();
        let mut work = Work::clone(work);
        let site = work.projects.iter_mut().find(|one| one.name == "site");
        site.unwrap().orchestrator = Some(PaneId(21));
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.frame();
        fake.presses("^1");
        assert_eq!(fake.window.state.at(), Some(HERE.on(TabId(20))));
        // Without one, the person stays where they are.
        fake.presses("^2");
        assert_eq!(fake.window.state.at(), Some(HERE.on(TabId(20))));
    }

    /// The agent in the first pane of each of these projects does this.
    fn does(fake: &mut Fake, all: &[(u64, &str)]) {
        let work = fake.window.state.machines[0].server.now().unwrap();
        let state = |(id, state): &(u64, &str)| {
            crate::sidebar::tests::status(id * 10 + 1, json!({ "state": state }))
        };
        let work = Work {
            statuses: all.iter().map(state).collect(),
            ..Work::clone(work)
        };
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.waits_for(1.0);
    }

    fn rests(fake: &mut Fake, seconds: f64) {
        fake.now += seconds;
        fake.waits_for(1.0);
    }

    #[test]
    fn a_project_at_the_bottom_is_up_while_an_agent_of_it_works() {
        let mut fake = three_projects();
        let (shop, site, bar) = (key_of('a', 1), key_of('a', 2), key_of('b', 1));
        let stands = |fake: &Fake| fake.window.state.project_places();
        fake.window.update(|s, tx| s.click(PC, None, tx));
        bottom_is(&mut fake, vec![shop.clone(), site.clone()]);
        let down = [
            (Standing::List, bar.clone()),
            (Standing::Bottom, shop.clone()),
            (Standing::Bottom, site.clone()),
        ];
        // Nothing else brings it up.
        for state in ["idle", "done", "blocked"] {
            does(&mut fake, &[(2, state)]);
            assert_eq!(stands(&fake), down);
        }

        // It comes below all others, with its tabs, and they stay where they are.
        let before = middle(&fake, "project-1-1");
        does(&mut fake, &[(2, "working")]);
        let up = [
            (Standing::List, bar.clone()),
            (Standing::Up, site.clone()),
            (Standing::Bottom, shop.clone()),
        ];
        assert_eq!(stands(&fake), up);
        assert_eq!(middle(&fake, "project-1-1"), before);
        assert!(middle(&fake, "tab-0-20").1 < 300.0);

        // Between two turns it stays, and a new one starts the wait again.
        let wait = crate::bottom::REST;
        for _ in 0..2 {
            does(&mut fake, &[(2, "idle")]);
            rests(&mut fake, wait / 2.0);
            assert_eq!(stands(&fake), up);
            does(&mut fake, &[(2, "working")]);
        }
        does(&mut fake, &[(2, "blocked")]);
        rests(&mut fake, wait);
        assert_eq!(stands(&fake), down);

        // The one in front stays until the person goes elsewhere.
        does(&mut fake, &[(2, "working")]);
        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(20)), None, tx));
        does(&mut fake, &[(2, "idle")]);
        rests(&mut fake, 2.0 * wait);
        assert_eq!(stands(&fake), up);
        fake.window.update(|s, tx| s.click(PC, None, tx));
        rests(&mut fake, 0.0);
        assert_eq!(stands(&fake), up);
        rests(&mut fake, wait);
        assert_eq!(stands(&fake), down);

        // A new window has one that works up at once.
        does(&mut fake, &[(2, "working")]);
        fake.window.state.bottom = Bottom::default();
        fake.frame();
        assert_eq!(stands(&fake), up);
    }

    #[test]
    fn no_project_moves_under_the_mouse_and_one_that_the_person_puts_back_stays() {
        let mut fake = three_projects();
        let (shop, site, bar) = (key_of('a', 1), key_of('a', 2), key_of('b', 1));
        let is_up = |fake: &Fake, key: &ProjectKey| {
            fake.window.state.standing_of(key) == Some(Standing::Up)
        };
        fake.window.update(|s, tx| s.click(PC, None, tx));
        // One that works while the person puts it there stays, until its agent starts again.
        does(&mut fake, &[(1, "working")]);
        bottom_is(&mut fake, vec![shop.clone(), site.clone()]);
        assert!(!is_up(&fake, &shop));
        let (x, y) = middle(&fake, "project-1-1");
        fake.window.pointer_move(x, y);
        fake.frame();
        does(&mut fake, &[(1, "idle"), (2, "working")]);
        does(&mut fake, &[(1, "working"), (2, "working")]);
        assert!(!is_up(&fake, &shop) && !is_up(&fake, &site));
        fake.window.pointer_move(SIDE + 200.0, 300.0);
        fake.waits_for(1.0);
        assert!(is_up(&fake, &shop) && is_up(&fake, &site));

        // The list has its end above those that are up, and there it is their own place.
        fake.called();
        let all = json!([bar, shop, site]);
        let at = middle(&fake, "project-0-2");
        for project in ["project-0-1", "project-1-1"] {
            drag(&mut fake, project, at);
            release(&mut fake, at);
        }
        assert_eq!(moves(&mut fake), [] as [Value; 0]);
        // Beside another one of the list it stays for good.
        let (x, y) = middle(&fake, "project-1-1");
        drag(&mut fake, "project-0-1", (x, y - 6.0));
        release(&mut fake, (x, y - 6.0));
        let args = json!({ "project": shop, "before": bar, "among": all });
        assert_eq!(moves(&mut fake), [args]);
        // On the foot it goes back at once, whatever it does.
        let foot = (100.0, 640.0);
        drag(&mut fake, "project-0-1", foot);
        release(&mut fake, foot);
        fake.waits_for(1.0);
        assert!(!is_up(&fake, &shop) && is_up(&fake, &site));
        let args = json!({ "project": shop, "bottom": true, "among": all });
        assert_eq!(moves(&mut fake), [args]);
    }

    #[test]
    fn the_bottom_takes_half_of_the_height_at_most_and_the_list_scrolls_above_it() {
        let mut fake = Fake::empty();
        let machine = String::from('a').repeat(32).try_into().unwrap();
        let one = |id: u64| project(id, &format!("p{id}"), vec![tab(id * 100, &[id * 100 + 1])]);
        fake.server.send_replace(Server::Known(Arc::new(Work {
            machine: Some(machine),
            projects: (1..=40).map(one).collect(),
            bottom: (21..=40).map(|id| key_of('a', id)).collect(),
            ..Work::default()
        })));
        fake.frame();
        let ([_, y, _, h], [_, top, _, high]) = (area(&fake, "projects"), area(&fake, "bottom"));
        assert!((y + h - top).abs() < 20.0 && high <= (h + high + 20.0) / 2.0);
        // Both scroll, so one can go to each of them.
        for id in [20, 40] {
            let tab = HERE.on(TabId(id * 100));
            fake.window.update(|s, tx| s.click(tab, None, tx));
            fake.waits_for(1.0);
            let [_, y, _, h] = area(&fake, &format!("tab-0-{}", id * 100));
            let [_, from, _, room] = area(&fake, if id == 20 { "projects" } else { "bottom" });
            assert!(y >= from && y + h <= from + room + 0.5, "{id}");
        }
    }

    /// The change comes from the server, so no input of a person starts it.
    #[test]
    fn projects_glide_to_a_new_order_and_what_folds_is_there_at_once() {
        for is_calm in [false, true] {
            let mut fake = three_projects();
            fake.window.core_mut().enable_motion_needs_cause();
            fake.window.state.settings.now.reduce_motion = match is_calm {
                true => ReduceMotion::On,
                false => ReduceMotion::Off,
            };
            fake.waits_for(1.0);
            let (shop, site, bar) = (key_of('a', 1), key_of('a', 2), key_of('b', 1));
            let y = |fake: &Fake, key: &str| middle(fake, key).1;
            let (first, last) = (y(&fake, "project-0-1"), y(&fake, "project-1-1"));
            order_is(&mut fake, vec![bar.clone(), shop, site]);
            // The tab goes with its project.
            let (head, tab) = (y(&fake, "project-1-1"), y(&fake, "tab-1-10"));
            assert_eq!(head < last - 1.0 && head > first + 1.0, !is_calm);
            let mut before = head;
            for _ in 0..60 {
                fake.frame();
                let now = y(&fake, "project-1-1");
                // Without a bounce.
                assert!(now <= before + 0.01 && now >= first - 0.01);
                assert!((y(&fake, "tab-1-10") - now - (tab - head)).abs() < 0.1);
                before = now;
            }
            assert!((before - first).abs() < 0.1 && !fake.window.animating());
            let tab = y(&fake, "tab-0-10");
            folds(&mut fake, vec![bar.clone()]);
            assert!(y(&fake, "tab-0-10") < tab - 10.0);
            let folded = y(&fake, "tab-0-10");
            fake.waits_for(0.5);
            assert_eq!(y(&fake, "tab-0-10"), folded);
        }
    }

    #[test]
    fn a_long_sidebar_scrolls_while_a_project_is_dragged_to_its_end() {
        let mut fake = Fake::empty();
        let machine = String::from('a').repeat(32).try_into().unwrap();
        let one = |id: u64| project(id, &format!("p{id}"), vec![tab(id * 100, &[id * 100 + 1])]);
        fake.server.send_replace(Server::Known(Arc::new(Work {
            machine: Some(machine),
            projects: (1..=20).map(one).collect(),
            ..Work::default()
        })));
        fake.frame();
        fake.called();
        let from = middle(&fake, "project-0-1");
        // Below it is the empty place at the bottom.
        let end = (from.0, 570.0);
        fake.window.pointer_down(from.0, from.1);
        fake.frame();
        fake.window.pointer_move(end.0, end.1);
        fake.waits_for(8.0);
        assert_eq!(
            fake.window.state.landing,
            Some((key_of('a', 1), Landing::After(key_of('a', 20))))
        );
        fake.window.pointer_up(end.0, end.1);
        fake.frame();
        assert_eq!(moves(&mut fake)[0]["after"], json!(key_of('a', 20)));
    }

    #[test]
    fn the_sidebar_follows_the_order_of_this_machine_and_a_command_moves_by_one() {
        let mut fake = three_projects();
        let (shop, site, bar) = (key_of('a', 1), key_of('a', 2), key_of('b', 1));
        // Between two of this machine. One that is gone takes no room, and one without a place is last.
        let gone = key_of('a', 9);
        order_is(&mut fake, vec![gone, site.clone(), bar.clone()]);
        let all = [site.clone(), bar.clone(), shop.clone()];
        assert_eq!(keys(&fake), all);
        // Its connection ends, and it stays there.
        fake.other_away();
        assert_eq!(keys(&fake), all);

        let shifts = |fake: &mut Fake, tab: u64, action: Action| {
            let tab = HERE.on(TabId(tab));
            fake.window.update(|s, tx| s.click(tab, None, tx));
            fake.window.update(|s, tx| s.act(action, tx));
            moves(fake)
        };
        let up = json!({ "project": shop, "before": bar, "among": all });
        assert_eq!(shifts(&mut fake, 10, Action::ProjectUp), [up]);
        assert!(shifts(&mut fake, 10, Action::ProjectDown).is_empty());
        let down = json!({ "project": site, "before": shop, "among": all });
        assert_eq!(shifts(&mut fake, 20, Action::ProjectDown), [down]);
        assert!(shifts(&mut fake, 20, Action::ProjectUp).is_empty());

        // The two sections do not mix: the first one at the bottom goes no further up, and one command takes it there
        // and back.
        let down = json!({ "project": shop, "bottom": true, "among": all });
        assert_eq!(shifts(&mut fake, 10, Action::ProjectBottom), [down]);
        bottom_is(&mut fake, vec![shop.clone()]);
        assert_eq!(keys(&fake), all);
        assert!(shifts(&mut fake, 10, Action::ProjectUp).is_empty());
        let up = json!({ "project": shop, "top": true, "among": all });
        assert_eq!(shifts(&mut fake, 10, Action::ProjectBottom), [up]);
    }

    #[test]
    fn a_project_goes_to_the_account_or_becomes_local() {
        let mut fake = Fake::empty();
        let mut shop = project(1, "shop", Vec::new());
        fake.has(vec![shop.clone()]);
        let turns = |fake: &mut Fake| {
            fake.window.update(|s, tx| s.act(Action::Local, tx));
            fake.called()
        };
        let args = json!({ "project": 1, "off": true });
        assert_eq!(turns(&mut fake), [("project.local", args)]);
        // Such as without a login. The person reads why, as the link says it.
        fake.window.update(|s, tx| s.act(Action::Local, tx));
        let Ok(Want::Call { failed, .. }) = fake.wants.try_recv() else {
            panic!("no call")
        };
        failed("connect first".to_owned());
        fake.frame();
        assert_eq!(
            fake.window.state.said.borrow().first(),
            Some("Connect first")
        );
        shop.place = kea_client::Place::Cloud { id: "a".into() };
        fake.has(vec![shop]);
        let args = json!({ "project": 1 });
        assert_eq!(turns(&mut fake), [("project.local", args)]);
    }

    #[test]
    fn without_a_pane_the_window_says_for_a_while_why_a_command_failed() {
        let mut fake = Fake::empty();
        fake.has(vec![project(1, "shop", Vec::new())]);
        let file =
            "leader_anywhere = 'ctrl+b'\n[leader_map]\n'c' = 'tab.new'\n'r' = 'pane rename x'";
        fake.window.state.take_keys(Ok(Keys::read(file).unwrap()));
        let commands = watch::channel(Some(Arc::new(some_commands()))).1;
        fake.window.state.machines[0].link.commands = commands;
        fake.frame();
        for (key, says) in [("^r", NEEDS_PANE), ("^c", "No such program")] {
            assert_eq!(fake.window.state.said.borrow().first(), None);
            fake.presses(key);
            fake.refuses();
            assert_eq!(fake.window.state.focus(), None);
            assert_eq!(fake.window.state.said.borrow().first(), Some(says));
            // A header is for what is wrong with a file.
            assert_eq!(fake.window.state.trouble(), None);
            fake.waits_for(10.1);
            assert_eq!(fake.window.state.said.borrow().first(), None);
        }
    }

    #[test]
    fn what_comes_after_a_command_that_moves_the_keys_is_for_the_next_pane() {
        let mut fake = fake_shop();
        let file =
            "leader_anywhere = 'ctrl+b'\n[leader_map]\n'f' = 'pane focus 2'\n'x' = 'pane close'";
        fake.window.state.take_keys(Ok(Keys::read(file).unwrap()));
        let commands = watch::channel(Some(Arc::new(some_commands()))).1;
        fake.window.state.machines[0].link.commands = commands;
        fake.called();
        fake.presses("^fa^x");
        assert_eq!(fake.called(), [("pane.focus", json!({ "pane": 2 }))]);
        let mut shop = shop(&[], &[]);
        shop[0].tabs[0].focus = Some(PaneId(2));
        fake.has(shop);
        fake.did(json!({}));
        assert_eq!(fake.called(), [("pane.close", json!({ "pane": 2 }))]);
        assert_eq!(typed(&mut fake), [(2, "a".to_owned())]);
        fake.presses("b");
        assert_eq!(typed(&mut fake), []);
        fake.did(json!({ "closed": "hidden" }));
        assert_eq!(typed(&mut fake), [(2, "b".to_owned())]);
    }

    #[test]
    fn a_letter_that_is_still_held_answers_no_question() {
        use crate::editor::talk::Asked;
        use kea_nvim::input::Input;
        use kea_nvim::talk::{Answer, Choice, Question};
        let mut fake = fake_shop();
        fake.has_editor(shop(&[], &[]), 1);
        let file = "leader_anywhere = 'ctrl+b'\n[list_keys]\n'y' = 'next'";
        fake.window.state.take_keys(Ok(Keys::read(file).unwrap()));
        let question = Question {
            number: 7,
            says: String::new(),
            answer: Answer::Choice {
                choices: vec![Choice {
                    label: "Yes".to_owned(),
                    key: "y".to_owned(),
                }],
                first: 0,
                is_replace: false,
                none: "escape",
            },
        };
        let Some(What::Editor(editor)) = fake.window.state.what(HERE.on(PaneId(1))) else {
            panic!("no editor");
        };
        editor.asked = Asked::next(None, Some(question), None, 0.0);
        fake.waits_for(1.0);
        fake.editors[0].1.heard();
        let y = || rune::Key::Text("y".to_owned());
        fake.gets(y(), true);
        assert_eq!(fake.editors[0].1.heard(), []);
        fake.gets(y(), false);
        let answer = Input::Answer {
            question: 7,
            choice: Some(0),
        };
        assert_eq!(fake.editors[0].1.heard(), [answer]);
    }

    #[test]
    fn a_computer_of_the_account_is_there_once_and_goes_with_it() {
        let mut fake = Fake::with(2);
        let id = |c: char| MachineId::try_from(c.to_string().repeat(32)).ok().unwrap();
        let computer = |c, host: &str, seen| Computer {
            machine: id(c),
            host: host.to_owned(),
            seen,
        };
        let own = |fake: &mut Fake, computers| {
            let work = Work {
                machine: Some(id('a')),
                computers,
                ..Work::default()
            };
            fake.server.send_replace(Server::Known(Arc::new(work)));
            fake.frame();
        };
        let names = |fake: &Fake| {
            let there = fake.window.state.machines.iter();
            let there = there.filter(|one| one.server != Server::Left);
            there.map(|one| one.name.clone()).collect::<Vec<_>>()
        };
        // Nobody met the one of the settings yet, so its name says that it is the same. One that never came has nothing
        // to show.
        let all = || {
            vec![
                computer('b', "pc", Some(1)),
                computer('c', "studio", Some(1)),
                computer('d', "new", None),
            ]
        };
        own(&mut fake, all());
        assert_eq!(names(&fake), ["mac", "pc", "studio"]);
        own(&mut fake, all());
        assert_eq!(names(&fake), ["mac", "pc", "studio"]);
        // It is not the one that the name said, so that one is there too.
        let meets = |fake: &mut Fake, c| {
            fake.other_is(Server::Known(Arc::new(Work {
                machine: Some(id(c)),
                ..Work::default()
            })));
            fake.frame();
        };
        meets(&mut fake, 'e');
        assert_eq!(names(&fake), ["mac", "pc", "studio", "pc"]);
        // The one of the settings is the studio itself.
        meets(&mut fake, 'c');
        assert_eq!(names(&fake), ["mac", "pc", "pc"]);
        // Away, it is tried again as soon as the server here saw it.
        fake.other_is(Server::Away {
            since: 1,
            why: "no route".to_owned(),
            work: Some(Arc::new(Work {
                machine: Some(id('c')),
                ..Work::default()
            })),
            is_hurried: false,
        });
        fake.frame();
        own(&mut fake, all());
        fake.other_called();
        let mut came = all();
        came[1].seen = Some(2);
        own(&mut fake, came.clone());
        assert_eq!(fake.other_called().1, ["connect"]);
        own(&mut fake, came);
        assert!(fake.other_called().1.is_empty());
        // One that left, and one that is there again in its old place.
        own(&mut fake, Vec::new());
        assert_eq!(names(&fake), ["mac", "pc"]);
        own(&mut fake, all());
        assert_eq!(names(&fake), ["mac", "pc", "pc"]);
        assert_eq!(fake.window.state.machines.len(), 4);
    }

    #[test]
    fn a_space_is_the_leader_only_where_no_program_is() {
        let mut fake = Fake::new(1, nested());
        fake.called();
        fake.presses(" x");
        assert_eq!(fake.called(), []);
        // Without `with_programs`, the panes are empty.
        let mut empty = tab(100, &[1]);
        empty.layout = pane(1);
        fake.has(vec![project(1000, "shop", vec![empty])]);
        fake.mouse((500.0, 640.0), (500.0, 640.0));
        fake.presses(" x");
        assert_eq!(fake.called(), [("pane.close", json!({ "pane": 1 }))]);
        fake.refuses();
        // No tab: a new one is what one can want.
        fake.has(vec![project(1000, "shop", vec![])]);
        fake.presses(" c");
        let new = json!({ "project": 1000, "app": "empty" });
        assert_eq!(fake.called(), [("tab.new", new)]);
    }

    #[test]
    fn a_dragged_border_is_one_command_and_stays_until_the_server_has_it() {
        let mut fake = Fake::new(1, nested());
        fake.called();
        let first = |fake: &Fake| {
            let layout = fake.window.state.layout().unwrap().into_owned();
            let area = fake.window.state.area().unwrap().0;
            place(&layout, area).panes[0].1.w
        };
        fake.mouse((600.0, 300.0), (500.0, 300.0));
        let resize = json!({ "pane": 2, "direction": "left", "by": 10.0 });
        assert_eq!(fake.called(), [("pane.resize", resize)]);
        assert_eq!(first(&fake), 500.0);
        // Another change of the tab does not move it back, and a refusal does.
        fake.shows(3, nested());
        assert_eq!(first(&fake), 500.0);
        fake.refuses();
        assert_eq!(first(&fake), 600.0);
        // A click on it is no move.
        fake.mouse((600.0, 300.0), (600.0, 300.0));
        assert_eq!(fake.called(), []);
    }

    impl Fake {
        /// Both machines have the same numbers: the project 1, the tab 10, and the panes 1 and 2.
        fn two() -> Fake {
            let mut fake = Fake::with(2);
            fake.has(vec![project(1, "shop", vec![tab(10, &[1, 2])])]);
            let projects = vec![project(1, "bar", vec![tab(10, &[1, 2])])];
            fake.other_is(Server::Known(Arc::new(Work {
                projects,
                ..Work::default()
            })));
            fake
        }

        fn other_is(&mut self, server: Server) {
            self.other.send_replace(server);
            self.frame();
        }

        fn other_away(&mut self) {
            let work = self.other.borrow().last().cloned();
            self.other_is(Server::Away {
                since: 0,
                why: "no route".to_owned(),
                work,
                is_hurried: false,
            });
        }

        /// What the window wants from the second machine: the panes that it shows, and the commands.
        fn other_called(&mut self) -> (Vec<Reader>, Vec<&'static str>) {
            let (mut readers, mut called) = (Vec::new(), Vec::new());
            while let Ok(want) = self.other_wants.try_recv() {
                match want {
                    Want::Show(_, reader) => readers.push(*reader),
                    Want::Edit(..) | Want::Pick(_) => {}
                    Want::Fetch(wanted) => self.fetches.push(wanted),
                    Want::Copy(copies) => self.copies.push(copies),
                    Want::Connect => called.push("connect"),
                    Want::Call { command, done, .. } => {
                        self.waits.push(done);
                        called.push(name(command));
                    }
                }
            }
            (readers, called)
        }
    }

    const PC: On<TabId> = On {
        machine: At(1),
        id: TabId(10),
    };

    #[test]
    fn an_end_of_an_agent_counts_as_seen_once_its_pane_is_in_view_of_the_front_window() {
        let mut fake = Fake::two();
        let tabs = vec![tab(10, &[1, 2]), tab(11, &[3])];
        fake.has(vec![project(1, "shop", tabs)]);
        let says = |fake: &mut Fake, states: &[(u64, &str)]| {
            let mut work = Work::clone(fake.window.state.machines[0].server.now().unwrap());
            let state = |(pane, state): &(u64, &str)| {
                crate::sidebar::tests::status(*pane, json!({ "state": state }))
            };
            work.statuses = states.iter().map(state).collect();
            fake.server.send_replace(Server::Known(Arc::new(work)));
            fake.frame();
        };
        let front = |fake: &mut Fake, is_in_front| {
            fake.window.update(|s, tx| s.fronts(is_in_front, tx));
            fake.frame();
        };
        let saw = |fake: &Fake, machine, pane| {
            let pane = On {
                machine,
                id: PaneId(pane),
            };
            fake.window.state.seen.contains(&pane)
        };
        // It was in view when it ended. The one in another tab was not.
        says(&mut fake, &[(1, "done"), (3, "done")]);
        assert!(saw(&fake, HERE, 1) && !saw(&fake, HERE, 3));
        front(&mut fake, false);
        says(&mut fake, &[(1, "done"), (2, "done"), (3, "done")]);
        assert!(!saw(&fake, HERE, 2));
        front(&mut fake, true);
        assert!(saw(&fake, HERE, 2));
        // It works again, out of view: what it ends with is new.
        front(&mut fake, false);
        says(&mut fake, &[(1, "working")]);
        says(&mut fake, &[(1, "done")]);
        assert!(!saw(&fake, HERE, 1));
        // A pane of another machine with the same number is another one.
        front(&mut fake, true);
        let mut work = Work::clone(fake.other.borrow().last().unwrap());
        work.statuses = vec![crate::sidebar::tests::status(2, json!({ "state": "done" }))];
        fake.other_is(Server::Known(Arc::new(work)));
        assert!(!saw(&fake, At(1), 2));
        fake.window.update(|s, tx| s.click(PC, None, tx));
        fake.frame();
        assert!(saw(&fake, At(1), 2) && !saw(&fake, HERE, 2));
    }

    #[test]
    fn dropped_files_go_to_the_terminal_under_them_and_to_another_machine_as_a_copy() {
        let files = || vec!["/a b/it's.png".into(), "/c.txt".into()];
        // Rune finds the element in one frame, and calls it in the next.
        let frames = |fake: &mut Fake| (0..2).for_each(|_| fake.frame());
        // The first pane has the keys, and the files come over the second.
        let over = Some((SIDE + 750.0, 300.0));
        let mut fake = fake_shop();
        fake.window.drag_files(files(), Some((SIDE + 50.0, 300.0)));
        frames(&mut fake);
        assert_eq!(fake.window.state.dragged_over, Some(HERE.on(PaneId(1))));
        // The room above and below the rows is a part of the pane.
        for y in [TITLE + 1.0, 659.0, 300.0] {
            fake.window.drag_files_to(Some((SIDE + 750.0, y)));
            frames(&mut fake);
            assert_eq!(fake.window.state.dragged_over, Some(HERE.on(PaneId(2))));
            fake.window.drag_files_to(Some((SIDE + 50.0, y)));
            frames(&mut fake);
            assert_eq!(fake.window.state.dragged_over, Some(HERE.on(PaneId(1))));
        }
        fake.window.drag_files_to(over);
        frames(&mut fake);
        assert_eq!(fake.window.state.dragged_over, Some(HERE.on(PaneId(2))));
        assert_eq!(fake.called(), []);
        fake.window.drop_files(files(), over);
        frames(&mut fake);
        assert_eq!(fake.window.state.dragged_over, None);
        assert_eq!(fake.window.state.focus(), Some(HERE.on(PaneId(2))));
        let args = json!({ "pane": 2, "files": ["/a b/it's.png", "/c.txt"] });
        let called = fake.called();
        assert!(called.contains(&("pane.drop", args)), "{called:?}");

        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1, 2])])]);
        fake.other_called();
        fake.window.drop_files(files(), over);
        frames(&mut fake);
        assert_eq!(fake.called(), []);
        assert!(!fake.other_called().1.contains(&"pane.drop"));
        let copies = fake.copies.pop().unwrap();
        assert_eq!((copies.pane, copies.program), (PaneId(2), ProgramId(102)));
        assert!(matches!(&copies.what, dropped::What::Files(all) if *all == files()));
        let says = |fake: &Fake, text: &str| {
            let all = fake.window.elements();
            let mut texts = all.iter().filter_map(|one| one.text.as_deref());
            texts.any(|one| one.contains(text))
        };
        // Mostly it is over in a moment.
        assert!(!says(&fake, "Copying"));
        fake.now += 1.0;
        copies.percent.send_replace(40);
        frames(&mut fake);
        assert!(says(&fake, "Copying 2 files to pc… 40 %"));
        (copies.failed)("the disk is full".to_owned());
        drop(copies.percent);
        frames(&mut fake);
        assert!(!says(&fake, "Copying") && says(&fake, "the disk is full"));
    }

    /// The state with a new tab can come after the word to show it.
    #[test]
    fn the_window_goes_to_the_tab_that_a_command_shows_when_it_is_there() {
        let mut fake = Fake::two();
        fake.frame();
        let (tell, shows) = watch::channel(None);
        fake.window.state.machines[1].link.shows = shows;
        // A machine cannot take the window away from another one, also not later.
        tell.send_replace(Some(Goes::Tab(TabId(10))));
        fake.frame();
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(10))));
        fake.window.update(|s, tx| s.click(PC, None, tx));
        tell.send_replace(Some(Goes::Tab(TabId(77))));
        fake.frame();
        assert_eq!(fake.window.state.shown, Shown::Tab(PC));
        fake.other_is(Server::Known(Arc::new(Work {
            projects: vec![project(1000, "shop", vec![tab(10, &[1]), tab(77, &[5])])],
            ..Work::default()
        })));
        let there = On {
            machine: At(1),
            id: TabId(77),
        };
        assert_eq!(fake.window.state.shown, Shown::Tab(there));
        // The page with the settings stays: no server knows it, and none takes the person away from it.
        fake.window.update(|s, tx| s.open_page(tx));
        tell.send_replace(Some(Goes::Tab(TabId(10))));
        fake.frame();
        assert!(matches!(fake.window.state.shown, Shown::Page(..)));
        fake.window.update(|s, tx| s.leave_page(tx));
        fake.frame();
        assert_eq!(fake.window.state.shown, Shown::Tab(there));
        // Once: the person can go away from it.
        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(10)), None, tx));
        fake.frame();
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(10))));
    }

    #[test]
    fn two_panes_with_one_number_are_not_mixed_and_each_action_goes_to_its_machine() {
        let mut fake = Fake::two();
        fake.frame();
        fake.types("here");
        assert_eq!(fake.typed_into(), [1]);
        assert!(fake.other_called().0.is_empty());
        fake.window.update(|s, tx| s.click(PC, None, tx));
        fake.frame();
        let (mut panes, _) = fake.other_called();
        assert_eq!(panes.len(), 2);
        fake.types("there");
        assert_eq!(panes[0].heard().1, "there");
        assert!(fake.typed_into().is_empty());
        for (keys, command) in [("^l", "pane.focus"), ("^z", ""), ("^v", "pane.split")] {
            fake.presses(keys);
            let expected: Vec<_> = Some(command)
                .filter(|c| !c.is_empty())
                .into_iter()
                .collect();
            assert_eq!(fake.other_called().1, expected, "{keys}");
            assert_eq!(fake.called(), [], "{keys}");
        }
        // The zoom is of that tab only.
        fake.did(json!({ "pane": 2 }));
        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(10)), None, tx));
        assert_eq!(fake.window.state.zoom(), Zoom::Off);
        fake.presses("^x");
        assert_eq!(fake.called(), [("pane.close", json!({ "pane": 1 }))]);
        assert!(fake.other_called().1.is_empty());
    }

    #[test]
    fn a_tab_of_a_lost_machine_stays_and_goes_on_when_it_is_back() {
        let mut fake = Fake::two();
        let known = fake.other.borrow().clone();
        fake.window.update(|s, tx| s.click(PC, None, tx));
        fake.other_away();
        assert_eq!(fake.window.state.shown, Shown::Tab(PC));
        assert_eq!(fake.window.state.running.len(), 2);
        // What happens here meanwhile changes nothing in it.
        fake.has(vec![]);
        assert_eq!(fake.window.state.shown, Shown::Tab(PC));
        fake.other_is(known);
        assert_eq!(fake.window.state.shown, Shown::Tab(PC));
        // The same panes, and not new ones.
        assert_eq!(fake.other_called().0.len(), 2);
        // The tab was closed while the machine was away.
        fake.other_away();
        fake.other_is(Server::Known(Arc::default()));
        assert_eq!(fake.window.state.shown, Shown::FirstOf(At(1)));
    }

    #[test]
    fn one_click_connects_with_a_machine_that_is_away() {
        let mut fake = Fake::two();
        fake.other_called();
        // No row names a machine that is there.
        let sign = |fake: &Fake| {
            let all = fake.window.elements();
            let is_it = |one: &&rune::ElementInfo| {
                one.role == "button" && one.label.as_deref().is_some_and(|l| l.starts_with("pc,"))
            };
            all.iter().find(is_it).map(|one| one.rect)
        };
        assert_eq!(sign(&fake), None);
        fake.other_away();
        fake.frame();
        // Its sign, on the row of what is there. The mouse counts from the left edge of the panes.
        let [x, y, w, h] = sign(&fake).unwrap();
        let below_name = (x + w / 2.0 - SIDE, y + h / 2.0);
        fake.mouse(below_name, below_name);
        assert_eq!(fake.other_called().1, ["connect"]);
        fake.window
            .update(|s, tx| s.pick(Choice::Connect(At(1)), tx));
        assert_eq!(fake.other_called().1, ["connect"]);
    }

    #[test]
    fn the_window_begins_with_the_first_machine_that_has_a_tab() {
        let mut fake = Fake::with(2);
        let projects = vec![project(1, "bar", vec![tab(10, &[1])])];
        let work = Arc::new(Work {
            projects,
            ..Work::default()
        });
        // Not before it is known what is here.
        fake.other_is(Server::Known(work));
        assert_eq!(fake.window.state.shown, Shown::First);
        fake.server.send_replace(Server::Away {
            since: 0,
            why: "no Kea server runs".to_owned(),
            work: None,
            is_hurried: false,
        });
        fake.frame();
        assert_eq!(fake.window.state.shown, Shown::Tab(PC));
    }

    #[test]
    fn a_cursor_stays_on_while_one_types_and_then_blinks() {
        assert_eq!(blink(10.0, 10.5), (true, 10.6));
        assert!(!blink(10.0, 10.7).0);
        assert!(blink(10.0, 10.6 + 0.6).0);
        assert!(!blink(10.0, 10.6 + 1.1).0);
    }

    fn pc_work(projects: Vec<Project>) -> Server {
        let statuses = Vec::new();
        Server::Known(Arc::new(Work {
            projects,
            statuses,
            ..Work::default()
        }))
    }

    /// The other machine shows its only tab, with one pane.
    fn on_pc(projects: Vec<Project>) -> Fake {
        let mut fake = Fake::two();
        fake.other_is(pc_work(projects));
        fake.frame();
        fake.called();
        fake.window.update(|s, tx| s.click(PC, None, tx));
        fake.frame();
        assert_eq!(fake.window.state.shown, Shown::Tab(PC));
        fake
    }

    #[test]
    fn a_name_moves_only_for_an_agent_that_is_known_to_work_and_not_with_less_motion() {
        fn is_still(fake: &mut Fake) -> bool {
            fake.waits_for(1.0);
            let next = fake.window.next_wake();
            !fake.window.animating() && next.is_none_or(|next| next.as_secs() >= 10)
        }
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        let mut work = Work::clone(fake.other.borrow().last().unwrap());
        let works = json!({ "pane": 1, "state": "working" });
        work.statuses = vec![serde_json::from_value(works).unwrap()];
        let work = Arc::new(work);
        fake.other_is(Server::Known(work.clone()));
        assert!(!is_still(&mut fake));
        fake.window.state.settings.now.reduce_motion = ReduceMotion::On;
        fake.other_is(Server::Known(work.clone()));
        assert!(is_still(&mut fake));
        fake.window.state.settings.now.reduce_motion = ReduceMotion::Off;
        fake.other_is(Server::Known(work.clone()));
        assert!(!is_still(&mut fake));
        fake.other_is(Server::Away {
            // The next whole minute, which the window waits for, is far away.
            since: footer::time(),
            why: "no route".to_owned(),
            work: Some(work),
            is_hurried: false,
        });
        assert!(is_still(&mut fake));
    }

    #[test]
    fn the_panel_of_waiting_agents_takes_no_keys_and_a_click_goes_to_the_pane() {
        let mut fake = two_tabs();
        let mut work = Work::clone(fake.server.borrow().last().unwrap());
        let asks =
            json!({ "pane": 4, "state": "blocked", "kind": "question", "asks": "Which one?" });
        work.statuses = vec![serde_json::from_value(asks).unwrap()];
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.waits_for(2.5);
        assert!(!fake.has_text("Which one?"));
        fake.waits_for(1.0);
        assert!(fake.has_text("Which one?"));
        fake.types("ls");
        assert_eq!(typed_here(&mut fake), "ls");
        fake.press("needs-0-4");
        assert_eq!(fake.window.state.focus(), Some(HERE.on(PaneId(4))));
        fake.waits_for(0.5);
        assert!(!fake.has_text("Which one?"));
        // Another program is in front, so the person does not see this pane.
        fake.window.update(|s, tx| s.fronts(false, tx));
        fake.frame();
        assert!(fake.has_text("Which one?"));
    }

    fn typed_here(fake: &mut Fake) -> String {
        let heard = fake.heard().into_iter();
        heard.map(|(_, _, typed)| typed).collect()
    }

    #[test]
    fn what_was_typed_for_a_pane_of_another_machine_never_comes_here() {
        // Its last pane closes, with text and a second close typed after it.
        let two = |tabs| {
            let other = project(2, "other", vec![tab(20, &[5])]);
            vec![project(1, "bar", tabs), other]
        };
        for projects in [
            |tabs| vec![project(1, "bar", tabs)],
            two as fn(Vec<Tab>) -> Vec<Project>,
        ] {
            let mut fake = on_pc(projects(vec![tab(10, &[1])]));
            fake.presses("^x");
            assert_eq!(fake.other_called().1, ["pane.close"]);
            fake.presses("rm^x");
            fake.other_is(pc_work(projects(vec![])));
            fake.did(json!({ "closed": "ended" }));
            assert_eq!(fake.window.state.shown.machine(), At(1));
            assert_eq!(typed_here(&mut fake), "");
            assert_eq!(fake.called(), []);
        }
        // Its last tab goes by itself while one types.
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        fake.presses("ex");
        fake.other_is(pc_work(vec![project(1, "bar", vec![])]));
        fake.presses("it");
        assert_eq!(fake.window.state.shown.machine(), At(1));
        assert_eq!(typed_here(&mut fake), "");
    }

    fn presses_paste(fake: &mut Fake) {
        fake.window.update(|s, tx| {
            let mods = match cfg!(target_os = "macos") {
                true => rune::Mods::LOGO | rune::Mods::CMD,
                false => rune::Mods::CTRL | rune::Mods::SHIFT,
            };
            let key = rune::Key::Command('v');
            assert!(on_key(s, &KeyEvent { key, mods }, tx));
        });
    }

    #[test]
    fn a_paste_whose_clipboard_is_late_goes_to_no_other_pane() {
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        presses_paste(&mut fake);
        let asked = fake.window.take_clipboard_read_requests();
        assert_eq!(asked.len(), 1);
        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(10)), None, tx));
        fake.frame();
        for one in asked {
            fake.window.complete_clipboard_read(one.id, "secret".into());
        }
        fake.frame();
        assert_eq!(typed_here(&mut fake), "");
    }

    #[test]
    fn copied_files_go_the_way_of_dropped_ones_and_not_as_their_names() {
        let file = || PathBuf::from("/a b/it's.png");
        let copied = || rune::ClipboardContent::new("it's.png").with_files([file()]);
        let pastes = |fake: &mut Fake, content: rune::ClipboardContent| {
            presses_paste(fake);
            for one in fake.window.take_clipboard_read_requests() {
                fake.window.complete_clipboard_read(one.id, content.clone());
            }
            fake.frame();
        };
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        fake.other_called();
        pastes(&mut fake, copied());
        assert!(!fake.other_called().1.contains(&"pane.drop"));
        let copies = fake.copies.pop().unwrap();
        assert_eq!((copies.pane, copies.program), (PaneId(1), ProgramId(101)));
        assert!(matches!(&copies.what, dropped::What::Files(all) if *all == [file()]));

        let running =
            json!({ "program": 5, "command": "claude", "state": { "running": { "pid": 1 } } });
        let mut fake = Fake::empty();
        has_program(&mut fake, running, false);
        fake.called();
        pastes(&mut fake, copied());
        let args = json!({ "pane": 1, "files": ["/a b/it's.png"] });
        assert!(fake.called().contains(&("pane.drop", args)));
        assert_eq!(typed_last(&mut fake), "");
        // Words stay words, also when they are a path.
        pastes(&mut fake, "/a b/it's.png".into());
        assert_eq!(typed_last(&mut fake), "/a b/it's.png");
    }

    #[test]
    fn an_image_without_text_goes_to_the_pane_that_had_the_keys_and_to_no_other() {
        let png = [
            &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..],
            &[0, 0, 0, 2, 0, 0, 0, 3],
        ]
        .concat();
        let image = |text: &str| {
            let image = rune::ClipboardImage::from_png(png.clone()).unwrap();
            rune::ClipboardContent::new(text).with_image(image)
        };
        // With text too, late, and as it should be.
        for (text, goes_away) in [("words", false), ("", true), ("", false)] {
            let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
            fake.other_called();
            presses_paste(&mut fake);
            let asked = fake.window.take_clipboard_read_requests();
            if goes_away {
                let there = HERE.on(TabId(10));
                fake.window.update(|s, tx| s.click(there, None, tx));
                fake.frame();
            }
            for one in asked {
                fake.window.complete_clipboard_read(one.id, image(text));
            }
            fake.frame();
            fake.called();
            fake.other_called();
            let copies = fake.copies.pop();
            if !text.is_empty() || goes_away {
                assert!(copies.is_none(), "{text}");
                continue;
            }
            let copies = copies.unwrap();
            assert_eq!((copies.pane, copies.program), (PaneId(1), ProgramId(101)));
            let dropped::What::Image { name, bytes } = copies.what else {
                panic!("no image");
            };
            assert!(name.starts_with("screenshot-") && name.ends_with(".png"));
            assert_eq!(bytes, png);
        }
    }

    #[test]
    fn this_machine_does_not_wait_for_an_action_on_another_one() {
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        fake.presses("^va");
        fake.other_called();
        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(10)), None, tx));
        fake.presses("local");
        fake.frame();
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(10))));
        assert_eq!(typed_here(&mut fake), "local");
    }

    const BACK: kea_term::Key = kea_term::Key::BACKSPACE;
    const ESC: kea_term::Key = kea_term::Key::ESCAPE;

    /// The panes 1 and 2 have programs. The pane 3 is empty, and the person went there by a split.
    /// The list is the one of the starting file: `c`, `p`, `t`, and `o`.
    fn asking() -> Fake {
        let mut fake = fake_shop();
        fake.presses("^v");
        fake.has_empty(shop(&[3], &[]), &[3]);
        fake.did(json!({ "pane": 3 }));
        focus_is(&mut fake, 3);
        assert!(fake.window.state.asks());
        fake
    }

    /// The server gives the keys to this pane of [`shop`] with the pane 3, which is empty.
    fn focus_is(fake: &mut Fake, focus: u64) {
        fake.called();
        let mut shop = shop(&[3], &[]);
        shop[0].tabs[0].focus = Some(PaneId(focus));
        fake.has_empty(shop, &[3]);
        fake.refuses();
        fake.called();
    }

    /// The pane 3 has a program now.
    fn filled(fake: &mut Fake) {
        let mut shop = shop(&[3], &[]);
        shop[0].tabs[0].focus = Some(PaneId(3));
        fake.has(shop);
    }

    fn typed(fake: &mut Fake) -> Vec<(u64, String)> {
        let heard = fake.heard().into_iter();
        let typed = heard.map(|(pane, _, typed)| (pane, typed));
        typed.filter(|(_, typed)| !typed.is_empty()).collect()
    }

    fn starts(program: Option<&str>) -> (&'static str, Value) {
        let mut args = json!({ "pane": 3 });
        if let Some(program) = program {
            let opens = Keys::read(START).unwrap().opens;
            let mut programs = opens.iter().filter_map(|entry| entry.program());
            args["program"] = json!(programs.find(|command| command[0] == program));
        }
        ("pane.start", args)
    }

    /// The server can start a program where another one ended.
    fn fills_ended(fake: &mut Fake) {
        start_takes(fake, &["shell_after"]);
    }

    /// And also what a restart took away.
    fn can_start_again(fake: &mut Fake) {
        start_takes(fake, &["shell_after", "again"]);
    }

    fn start_takes(fake: &mut Fake, names: &[&str]) {
        let arg = |name| json!({ "name": name, "about": "", "type": "flag", "optional": true });
        let args: Vec<_> = names.iter().map(arg).collect();
        let start = json!([{ "name": "pane.start", "about": "", "result": [], "args": args }]);
        let start = serde_json::from_value(start).unwrap();
        let commands = watch::channel(Some(Arc::new(start))).1;
        fake.window.state.machines[0].link.commands = commands;
    }

    /// The only pane has this program, and the window knows how it is. `over`: nothing comes from it any more.
    fn has_program(fake: &mut Fake, terminal: Value, over: bool) {
        let mut only = tab(10, &[1]);
        let mut there = pane(1);
        if let Layout::Pane(pane) = &mut there {
            pane.content = serde_json::from_value(json!({ "terminal": terminal })).unwrap();
        }
        only.layout = there;
        fake.has(vec![project(1, "shop", vec![only])]);
        fake.called();
        let contact = match over {
            true => Contact::Over("It ended.".to_owned()),
            false => Contact::Showing,
        };
        fake.readers.last().unwrap().1.says(contact);
        fake.frame();
    }

    fn typed_last(fake: &mut Fake) -> String {
        fake.called();
        fake.readers.last_mut().unwrap().1.heard().1
    }

    #[test]
    fn the_key_that_empties_a_prompt_is_one_ctrl_u_and_many_for_an_agent() {
        let (empties, once) = match cfg!(target_os = "macos") {
            true => ("super+backspace", "\x15"),
            false => ("ctrl+shift+backspace", "\x15"),
        };
        let empties: kea_term::Key = empties.parse().unwrap();
        let mut fake = Fake::empty();
        let shell = json!({ "program": 6, "command": "zsh", "state": { "running": { "pid": 2 } } });
        has_program(&mut fake, shell, false);
        fake.key(empties.clone());
        assert_eq!(typed_last(&mut fake), once);

        let Server::Known(work) = fake.server.borrow().clone() else {
            panic!("the window knows the server");
        };
        let says = json!({ "state": "idle", "app": "claude-code" });
        let statuses = vec![crate::sidebar::tests::status(1, says)];
        let work = Work {
            statuses,
            ..Work::clone(&work)
        };
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.frame();
        fake.key(empties);
        assert_eq!(typed_last(&mut fake), once.repeat(ROWS_OF_A_PROMPT));
    }

    #[test]
    fn a_long_command_loses_its_middle_and_says_so() {
        let cell = |c: char| if c.is_ascii() || c == '…' { 1.0 } else { 2.0 };
        let shown = |command: &str| in_rows(command, 40.0, 3, cell);
        assert_eq!(shown("just build"), ["just build"]);
        assert_eq!(shown(&"a".repeat(120)).concat(), "a".repeat(120));
        for letter in ["a", "漢"] {
            let long = format!("sh -c '{}; rm it'", letter.repeat(5000));
            let rows = shown(&long);
            assert!(rows.len() <= 3, "{rows:?}");
            let all = rows.concat();
            assert!(
                all.starts_with("sh -c '") && all.ends_with("; rm it'"),
                "{all}"
            );
            let (_, sign) = all.split_once(" … ").unwrap();
            let count: usize = sign.split(' ').next().unwrap().parse().unwrap();
            let kept =
                all.chars().count() - format!(" … {count} characters left out … ").chars().count();
            assert_eq!(kept + count, long.chars().count());
        }
        // A pane that is too narrow for more still says it.
        let small = in_rows(&"a".repeat(500), 4.0, 3, cell).concat();
        assert!(small.contains("500 characters left out"), "{small}");
    }

    #[test]
    fn enter_opens_a_shell_where_a_program_ended_and_never_by_accident() {
        const ENTER: kea_term::Key = kea_term::Key::ENTER;
        let runs = json!({ "program": 5, "command": "just", "state": { "running": { "pid": 1 } } });
        let ended = json!({ "program": 5, "command": "just", "state": { "ended": { "code": 1 } } });
        let shell = json!({ "program": 6, "command": "zsh", "state": { "running": { "pid": 2 } } });
        let opens = ("pane.start", json!({ "pane": 1 }));

        let mut fake = Fake::empty();
        fills_ended(&mut fake);
        has_program(&mut fake, runs, false);
        fake.waits_for(1.0);
        has_program(&mut fake, ended.clone(), true);
        // This one was for the program.
        fake.key(ENTER);
        // And so is a line that one goes on to type.
        fake.waits_for(1.0);
        fake.types("ls");
        fake.key(ENTER);
        assert_eq!(fake.called(), []);
        fake.waits_for(1.0);
        fake.key(ENTER);
        assert_eq!(fake.called(), [opens]);
        // What one types now is for the shell.
        fake.types("make");
        typed_last(&mut fake);
        has_program(&mut fake, shell, false);
        fake.did(json!({}));
        assert_eq!(typed_last(&mut fake), "make");

        // One that was held since the program ran, where the first repeat comes late.
        let mut fake = Fake::empty();
        fills_ended(&mut fake);
        has_program(&mut fake, ended.clone(), true);
        fake.waits_for(1.0);
        fake.gets(rune::Key::Enter, true);
        assert_eq!(fake.called(), []);

        // What a restart took away starts again only when the pane shows its command.
        let lost = json!({ "program": 5, "command": "/usr/bin/just", "state": "lost" });
        for knows in [true, false] {
            let mut fake = Fake::empty();
            fills_ended(&mut fake);
            if knows {
                can_start_again(&mut fake);
            }
            has_program(&mut fake, lost.clone(), true);
            fake.waits_for(1.0);
            fake.key(ENTER);
            assert_eq!(fake.called(), [("pane.start", json!({ "pane": 1 }))]);
        }

        // With nothing known of it, the shell opens.
        for (known, starts) in [
            (Some("just 'a b'"), json!({ "pane": 1, "again": true })),
            (None, json!({ "pane": 1 })),
        ] {
            let mut fake = Fake::empty();
            can_start_again(&mut fake);
            has_program(&mut fake, lost.clone(), true);
            let gone = Contact::Gone(known.map(str::to_owned));
            fake.readers.last().unwrap().1.says(gone);
            fake.frame();
            fake.waits_for(1.0);
            fake.key(ENTER);
            assert_eq!(fake.called(), [("pane.start", starts)]);
        }

        // A server from before cannot do it, and hears nothing.
        let mut fake = Fake::empty();
        has_program(&mut fake, ended, true);
        fake.waits_for(1.0);
        fake.key(ENTER);
        assert_eq!(fake.called(), []);
    }

    #[test]
    fn the_shell_after_an_agent_gets_no_half_line_that_was_for_the_agent() {
        let agent = |state: Value| json!({ "program": 5, "command": "claude", "state": state, "after": "shell" });
        let shell = json!({ "program": 6, "command": "zsh", "state": { "running": { "pid": 2 } } });
        for (is_half, gets) in [(true, ""), (false, "ls")] {
            let mut fake = Fake::empty();
            fills_ended(&mut fake);
            has_program(&mut fake, agent(json!({ "running": { "pid": 1 } })), false);
            fake.types("/exit");
            if !is_half {
                fake.key(kea_term::Key::ENTER);
            }
            has_program(&mut fake, agent(json!({ "ended": { "code": 0 } })), true);
            has_program(&mut fake, shell.clone(), false);
            fake.types("ls");
            assert_eq!(typed_last(&mut fake), gets);
            fake.waits_for(1.0);
            fake.types("pwd");
            assert_eq!(typed_last(&mut fake), "pwd");
        }
    }

    #[test]
    fn the_shell_after_an_agent_gets_no_late_paste_that_was_for_the_agent() {
        let agent = json!({ "program": 5, "command": "claude", "state": { "running": { "pid": 1 } }, "after": "shell" });
        let shell = json!({ "program": 6, "command": "zsh", "state": { "running": { "pid": 2 } } });
        let mut fake = Fake::empty();
        has_program(&mut fake, agent, false);
        presses_paste(&mut fake);
        let asked = fake.window.take_clipboard_read_requests();
        has_program(&mut fake, shell, false);
        for one in asked {
            fake.window.complete_clipboard_read(one.id, "make\n".into());
        }
        fake.frame();
        assert_eq!(typed_last(&mut fake), "");
    }

    #[test]
    fn an_agent_from_the_list_goes_on_as_a_shell_where_the_server_can_do_it() {
        let mut fake = asking();
        fills_ended(&mut fake);
        fake.waits_for(1.0);
        fake.presses("c");
        let (command, mut args) = starts(Some("claude"));
        args["shell_after"] = json!(true);
        assert_eq!(fake.called(), [(command, args)]);
        fake.refuses();
        // The shell itself has none after it.
        fake.waits_for(1.0);
        fake.presses("t");
        assert_eq!(fake.called(), [starts(None)]);
    }

    #[test]
    fn an_empty_pane_starts_nothing_before_a_letter_of_the_list() {
        let mut fake = asking();
        fake.key(kea_term::Key::ENTER);
        // No letter of the list. Then the `c` and the `t` in the same text are none either.
        fake.presses("echo t");
        fake.key(kea_term::Key::ENTER);
        fake.window
            .update(|s, tx| s.does(Did::Paste("cat\nmany lines\n".to_owned()), tx));
        assert_eq!(fake.called(), []);
        // One takes the whole paste back, and then each key.
        for _ in 0..1 + "echo t".len() {
            fake.key(BACK);
        }
        // Esc does it at once, and never closes the pane.
        fake.presses("xc");
        fake.key(ESC);
        fake.key(ESC);
        assert_eq!(fake.called(), []);
        fake.presses("C");
        assert_eq!(fake.called(), [starts(Some("claude"))]);
        assert_eq!(typed(&mut fake), []);
    }

    #[test]
    fn a_letter_that_is_still_held_starts_nothing() {
        for came in [false, true] {
            let mut fake = fake_shop();
            fake.presses("^c");
            for _ in 0..40 {
                fake.holds("c");
            }
            if came {
                let mut two = shop(&[], &[11]);
                two[0].tabs[1].focus = Some(PaneId(111));
                fake.has_empty(two, &[111]);
                fake.did(json!({ "tab": 11, "pane": 111 }));
                assert!(fake.window.state.asks());
            }
            fake.called();
            for _ in 0..40 {
                fake.holds("c");
            }
            assert_eq!(fake.called(), []);
        }
        // Nor does the letter that chose run into the program, when the server is late.
        let mut fake = fake_shop();
        fake.presses("^vt");
        fake.holds("t");
        fake.has_empty(shop(&[3], &[]), &[3]);
        fake.did(json!({ "pane": 3 }));
        assert_eq!(fake.called().last(), Some(&starts(None)));
        fake.holds("t");
        filled(&mut fake);
        fake.did(json!({}));
        assert_eq!(typed(&mut fake), []);
    }

    #[test]
    fn a_split_a_letter_and_a_command_in_one_go_reach_the_new_program() {
        let mut fake = fake_shop();
        fake.presses("^vtecho");
        assert_eq!(fake.called().len(), 1);
        fake.has_empty(shop(&[3], &[]), &[3]);
        fake.did(json!({ "pane": 3 }));
        assert_eq!(fake.called().last(), Some(&starts(None)));
        // The server shows the program before it says that it runs.
        filled(&mut fake);
        fake.presses(" hi");
        assert_eq!(typed(&mut fake), []);
        fake.did(json!({}));
        assert_eq!(typed(&mut fake), [(3, "echo hi".to_owned())]);
    }

    #[test]
    fn a_space_after_a_split_is_the_leader_and_one_after_the_letter_is_text() {
        let mut fake = fake_shop();
        fake.presses("^v x");
        fake.has_empty(shop(&[3], &[]), &[3]);
        fake.did(json!({ "pane": 3 }));
        let close = ("pane.close", json!({ "pane": 3 }));
        assert_eq!(fake.called().last(), Some(&close));
        let mut fake = asking();
        fake.presses("t x");
        filled(&mut fake);
        fake.did(json!({}));
        assert_eq!(typed(&mut fake), [(3, " x".to_owned())]);
    }

    #[test]
    fn when_the_keys_come_to_an_empty_pane_by_themselves_the_first_one_is_dropped() {
        // Its neighbour ends while one types.
        let came = || {
            let mut fake = asking();
            focus_is(&mut fake, 1);
            fake.presses("a");
            focus_is(&mut fake, 3);
            assert!(fake.window.state.asks());
            fake
        };
        // The word that one types, and one can choose after a moment.
        let mut fake = came();
        fake.presses("ct");
        assert_eq!(fake.called(), []);
        fake.key(ESC);
        fake.waits_for(1.0);
        fake.presses("t");
        assert_eq!(fake.called(), [starts(None)]);
        // Also a space is no leader then.
        let mut fake = came();
        fake.presses(" x");
        assert_eq!(fake.called(), []);
        // Who goes there can choose at once: by a click in it, and by the keys.
        let mut fake = came();
        fake.mouse((250.0, 640.0), (250.0, 640.0));
        fake.presses("t");
        assert_eq!(fake.called(), [starts(None)]);
        let mut fake = came();
        fake.presses("^h^l");
        fake.called();
        fake.presses("t");
        assert_eq!(fake.called(), [starts(None)]);
        // The person closed the pane before it, with a letter after that.
        let mut fake = asking();
        focus_is(&mut fake, 1);
        fake.presses("^xc");
        fake.called();
        let mut left = shop(&[], &[]);
        left[0].tabs[0] = tab(10, &[3, 2]);
        fake.has_empty(left, &[3]);
        fake.did(json!({ "closed": "ended" }));
        assert_eq!(fake.called(), []);
    }

    #[test]
    fn the_answer_that_a_pane_has_the_keys_changes_nothing_in_it() {
        let mut fake = fake_shop();
        fake.presses("^v");
        fake.has_empty(shop(&[3], &[]), &[3]);
        fake.did(json!({ "pane": 3 }));
        assert_eq!(fake.called().len(), 1);
        // The state and the answer come in the same frame.
        let mut now = fake.server.borrow().last().unwrap().projects.clone();
        now[0].tabs[0].focus = Some(PaneId(3));
        let _ = fake.waits.pop().unwrap().send(Ok(Map::new()));
        fake.has(now);
        fake.presses("t");
        assert_eq!(fake.called(), [starts(None)]);
    }

    #[test]
    fn a_wrong_text_is_gone_when_one_comes_back() {
        let mut fake = asking();
        fake.presses("ec^h");
        focus_is(&mut fake, 2);
        fake.presses("b^l");
        focus_is(&mut fake, 3);
        fake.presses("p");
        assert_eq!(fake.called(), [starts(Some("pi"))]);
        assert_eq!(typed(&mut fake), [(2, "b".to_owned())]);
    }

    #[test]
    fn a_program_that_cannot_start_leaves_the_pane_and_nothing_gets_its_keys() {
        let mut fake = asking();
        fake.presses("pec");
        assert_eq!(fake.called(), [starts(Some("pi"))]);
        // The server shows the program for a moment, and takes it away again.
        filled(&mut fake);
        focus_is(&mut fake, 3);
        // The rest of the line, with letters of the list, also after a while.
        fake.waits_for(1.0);
        fake.presses("cho pct");
        assert_eq!(fake.called(), []);
        fake.key(ESC);
        fake.presses("t");
        assert_eq!(fake.called(), [starts(None)]);
        // It says no before one typed anything more.
        fake.refuses();
        fake.presses("c");
        assert_eq!(fake.called(), []);
        fake.key(ESC);
        fake.waits_for(1.0);
        fake.presses("c");
        assert_eq!(fake.called().len(), 1);
        assert_eq!(typed(&mut fake), []);
        // No answer, or no connection: the pane says so, and asks again.
        let told = |fake: &Fake| {
            let empty = fake.window.state.empty.as_ref();
            empty.is_some_and(|empty| !empty.does.says(None).is_empty())
        };
        fake.waits_for(9.0);
        assert!(fake.window.state.asks() && told(&fake));
        fake.presses("c");
        fake.loses();
        assert!(fake.window.state.asks() && told(&fake));
    }

    #[test]
    fn a_pane_gets_the_keys_of_its_present_program_and_says_why_one_did_not_start() {
        let starting = |fake: &mut Fake, program: u64, state: Value| {
            let mut shop = shop(&[3], &[]);
            shop[0].tabs[0].focus = Some(PaneId(3));
            let Layout::Split { parts, .. } = &mut shop[0].tabs[0].layout else {
                unreachable!()
            };
            let Layout::Pane(pane) = &mut parts[2].layout else {
                unreachable!()
            };
            pane.content = serde_json::from_value(json!({ "terminal": {
                "program": program, "command": "/bin/sh", "state": state,
            }}))
            .unwrap();
            fake.has(shop);
        };
        let mut fake = asking();
        fake.presses("p");
        starting(&mut fake, 50, json!("starting"));
        // The refusal comes before the state without the program.
        fake.refuses();
        focus_is(&mut fake, 3);
        let empty = fake.window.state.empty.as_ref().unwrap();
        assert!(!empty.does.says(None).is_empty());
        fake.waits_for(1.0);
        fake.presses("ta");
        fake.called();
        starting(&mut fake, 51, json!("starting"));
        starting(&mut fake, 51, json!({ "running": { "pid": 1 } }));
        // The connection to the first one is gone.
        fake.called();
        fake.readers.drain(..fake.readers.len() - 1);
        fake.did(json!({}));
        assert_eq!(typed(&mut fake), [(3, "a".to_owned())]);
    }

    #[test]
    fn what_was_typed_never_reaches_a_program_that_somebody_else_started() {
        // Both start one. The other one has it.
        let mut fake = asking();
        fake.presses("trm");
        fake.called();
        filled(&mut fake);
        let taken = || Refused {
            reason: Reason::NotEmpty,
            cause: None,
            ..no()
        };
        let _ = fake.waits.pop().unwrap().send(Err(taken()));
        fake.frame();
        fake.presses(" -r x");
        assert_eq!(typed(&mut fake), []);
        // After a pause, the person has seen it.
        fake.waits_for(1.0);
        fake.presses("y");
        assert_eq!(typed(&mut fake), [(3, "y".to_owned())]);
        // Nor is it closed by a close that was meant for one's own, also while it still starts.
        let mut fake = asking();
        fake.presses("t^xa");
        fake.called();
        let mut starting = shop(&[3], &[]);
        starting[0].tabs[0].focus = Some(PaneId(3));
        let Layout::Split { parts, .. } = &mut starting[0].tabs[0].layout else {
            unreachable!()
        };
        let Layout::Pane(pane) = &mut parts[2].layout else {
            unreachable!()
        };
        pane.content = serde_json::from_value(json!({ "terminal": {
            "program": 50, "command": "/bin/sh", "state": "starting",
        }}))
        .unwrap();
        fake.has(starting);
        let _ = fake.waits.pop().unwrap().send(Err(taken()));
        fake.frame();
        assert_eq!(fake.called(), []);
        // An agent fills it while one types for the list.
        let mut fake = asking();
        filled(&mut fake);
        fake.presses("t");
        assert_eq!(fake.called(), []);
        assert_eq!(typed(&mut fake), []);
    }

    #[test]
    fn a_close_while_a_program_starts_comes_after_it_and_later_text_goes_to_the_next_pane() {
        type Closes<'a> = &'a dyn Fn(&mut Fake);
        let cross: Closes = &|fake| fake.mouse((980.0, 18.0), (980.0, 18.0));
        for closes in [cross, &|fake: &mut Fake| fake.presses("^x")] {
            for refused in [false, true] {
                let mut fake = asking();
                fake.presses("tone");
                fake.frame();
                fake.called();
                closes(&mut fake);
                fake.presses("two");
                assert_eq!(fake.called(), []);
                let expected = match refused {
                    true => {
                        fake.refuses();
                        vec![]
                    }
                    false => {
                        filled(&mut fake);
                        fake.did(json!({}));
                        vec![(3, "one".to_owned())]
                    }
                };
                let close = ("pane.close", json!({ "pane": 3 }));
                assert_eq!(fake.called(), [close]);
                assert_eq!(typed(&mut fake), expected);
                fake.has(shop(&[], &[]));
                fake.did(json!({ "closed": "ended" }));
                assert_eq!(typed(&mut fake), [(1, "two".to_owned())]);
            }
        }
    }

    /// One of an editor or of an agent, as the server says it.
    fn told(id: u64, from: Value, key: &str, state: &str, actions: Value) -> Notification {
        serde_json::from_value(json!({
            "id": id, "key": key, "title": format!("Note {id}"), "level": "warning", "from": from,
            "since": 5, "times": 1, "actions": actions, "state": state,
        }))
        .unwrap()
    }

    #[test]
    fn a_note_that_went_away_has_a_sign_until_the_list_opens_and_the_list_opens_its_card() {
        use kea_nvim::input::Input;
        use kea_nvim::talk::{Level, Notes, Says};
        let mut fake = Fake::empty();
        fake.has_editor(
            vec![project(1, "shop", vec![tab(10, &[1]), tab(11, &[2])])],
            1,
        );
        fake.frame();
        fake.called();
        fake.editors[0].1.draws(true);
        fake.frame();
        let pane = HERE.on(PaneId(1));
        let kea = json!({ "who": "kea", "pane": 1 });
        let notes = [(1, Level::Info), (2, Level::Warning)].map(|(number, level)| Note {
            number,
            level,
            says: Says::of(&format!("Note {number}")),
            times: 1,
            offer: None,
        });
        let now = fake.now;
        let said = fake.window.state.said(Some(pane)).unwrap();
        said.take(Notes(notes.to_vec()), now);
        let has_sign = |fake: &Fake| {
            let s = &fake.window.state;
            s.notices().any(|(at, one)| s.is_missed(at, one))
        };
        fake.says(vec![told(2, kea.clone(), "7/2", "new", json!([]))]);
        assert!(!has_sign(&fake));
        fake.waits_for(6.5);
        assert!(has_sign(&fake));
        let lists = |fake: &mut Fake| {
            fake.window
                .update(|s, tx| s.pick(Choice::Act(Action::Notices), tx));
        };
        lists(&mut fake);
        let mark = ("notify.mark", json!({ "notifications": [2] }));
        assert_eq!(fake.called(), [mark]);
        fake.says(vec![told(2, kea.clone(), "7/2", "seen", json!([]))]);
        assert!(!has_sign(&fake));
        // The row opens its card, although its time is over.
        fake.editors[0].1.heard();
        fake.gets(rune::Key::Enter, false);
        fake.frame();
        fake.waits_for(60.0);
        let first = |fake: &mut Fake, pane| {
            let said = fake.window.state.said(pane).unwrap();
            said.first().map(str::to_owned)
        };
        assert_eq!(first(&mut fake, Some(pane)).as_deref(), Some("Note 2"));
        assert_eq!(fake.editors[0].1.heard(), []);
        // Neovim gets this key too, for who writes there.
        fake.gets(rune::Key::Escape, false);
        fake.frame();
        assert_eq!(first(&mut fake, Some(pane)), None);
        assert_eq!(
            fake.editors[0].1.heard(),
            [Input::Keys(vec!["escape".to_owned()])]
        );
    }

    #[test]
    fn a_notification_of_an_agent_has_its_card_in_its_pane_or_in_the_window_and_only_success_is_done()
     {
        let mut fake = Fake::new(1, nested());
        let commands = watch::channel(Some(Arc::new(some_commands()))).1;
        fake.window.state.machines[0].link.commands = commands;
        fake.frame();
        fake.called();
        let agent = json!({ "who": "pane", "pane": 1 });
        let script = json!({ "who": "unknown" });
        let action = json!([{ "label": "Do it", "command": ["pane", "rename", "1", "shop"] }]);
        let mut all = vec![told(3, script.clone(), "a", "new", json!([]))];
        all.push(told(4, agent, "b", "new", action));
        fake.says(all.clone());
        let first = |fake: &mut Fake, pane| {
            let said = fake.window.state.said(pane).unwrap();
            said.first().map(str::to_owned)
        };
        let pane = Some(HERE.on(PaneId(1)));
        assert_eq!(first(&mut fake, None).as_deref(), Some("Note 3"));
        assert_eq!(first(&mut fake, pane).as_deref(), Some("Note 4"));
        let does = Choice::Notice(HERE.on(4), Some(1));
        fake.window.update(|s, tx| s.pick(does.clone(), tx));
        assert_eq!(fake.called().len(), 1);
        fake.refuses();
        assert_eq!(fake.called(), []);
        // It gives a pane, such as `edit`. The keys go there, but not from under somebody who types meanwhile.
        let mark = json!({ "notifications": [4], "action": 1 });
        let focus = ("pane.focus", json!({ "pane": 3 }));
        for (typed, calls) in [
            ("a", vec![("notify.mark", mark.clone())]),
            ("", vec![("notify.mark", mark), focus]),
        ] {
            fake.window.update(|s, tx| s.pick(does.clone(), tx));
            fake.called();
            fake.frame();
            if !typed.is_empty() {
                fake.types(typed);
            }
            assert_eq!(fake.window.state.focus(), pane);
            fake.did(json!({ "pane": 3 }));
            assert_eq!(fake.called(), calls);
        }
        // The cross closes it for all windows, and the server says it.
        fake.window.update(|s, _| s.close_note(None, 3));
        assert_eq!(
            fake.called(),
            [("notify.dismiss", json!({ "notification": 3 }))]
        );
        all[0].state = NotificationState::Dismissed;
        all[1].state = NotificationState::Done { action: 1 };
        fake.says(all);
        assert_eq!(
            (first(&mut fake, None), first(&mut fake, pane)),
            (None, None)
        );
    }

    #[test]
    fn a_click_while_a_program_starts_stays_or_goes_elsewhere() {
        let mut fake = asking();
        fake.presses("t");
        fake.called();
        // In the pane itself: the keys still wait for it.
        fake.mouse((980.0, 640.0), (980.0, 640.0));
        fake.presses("a");
        filled(&mut fake);
        fake.did(json!({}));
        assert_eq!(typed(&mut fake), [(3, "a".to_owned())]);
        // In another one: that has the keys at once.
        let mut fake = asking();
        fake.presses("t");
        fake.called();
        fake.mouse((50.0, 300.0), (50.0, 300.0));
        fake.presses("b");
        assert_eq!(typed(&mut fake), [(1, "b".to_owned())]);
        // That one ends before the program runs: what was for it goes nowhere.
        let mut fake = asking();
        fake.presses("ta");
        fake.mouse((50.0, 300.0), (50.0, 300.0));
        fake.presses("b");
        let mut left = shop(&[], &[]);
        left[0].tabs[0] = tab(10, &[3, 2]);
        fake.has(left);
        fake.did(json!({}));
        assert_eq!(typed(&mut fake), [(3, "a".to_owned())]);
    }

    #[test]
    fn a_click_on_a_line_of_any_empty_pane_starts_it_there() {
        for focus in [3, 1] {
            let mut fake = asking();
            focus_is(&mut fake, focus);
            // The third line. The pane is from 200 to 1000.
            fake.mouse((600.0, 381.0), (600.0, 381.0));
            assert_eq!(fake.called().last(), Some(&starts(None)), "{focus}");
        }
    }

    /// A window with the panes 1 and 2, where 2 has the keys, and these questions.
    fn with_questions(fake: &mut Fake, questions: &[(u64, u64, bool)]) {
        let mut projects = shop(&[], &[]);
        projects[0].tabs[0].focus = Some(PaneId(2));
        let blocked = |pane: u64| {
            let status = json!({ "pane": pane, "state": "blocked", "kind": "question" });
            serde_json::from_value(status).unwrap()
        };
        let panes = questions.iter().map(|(_, pane, _)| *pane);
        let questions = questions.iter().map(|(id, pane, typed)| Question {
            id: QuestionId(*id),
            pane: PaneId(*pane),
            typed: *typed,
        });
        fake.server.send_replace(Server::Known(Arc::new(Work {
            projects,
            statuses: panes.map(blocked).collect(),
            questions: questions.collect(),
            ..Work::default()
        })));
        fake.frame();
    }

    /// The question that the panel has.
    fn asked(fake: &Fake) -> Option<u64> {
        let search = fake.window.state.searches()?;
        search.question().map(|question| question.id.0)
    }

    #[test]
    fn a_question_opens_by_itself_only_for_who_typed_its_command() {
        let mut fake = Fake::empty();
        with_questions(&mut fake, &[]);
        // An agent asks in the pane that has the keys, and somebody typed a command in another one.
        with_questions(&mut fake, &[(5, 2, false), (6, 1, true)]);
        assert_eq!(asked(&fake), None);
        // One that waited does not come up when the focus comes to its pane.
        fake.window.update(|s, _| s.choose(HERE.on(PaneId(1))));
        fake.frame();
        assert_eq!(asked(&fake), None);
        with_questions(&mut fake, &[]);
        fake.window.update(|s, _| s.choose(HERE.on(PaneId(2))));
        fake.window.state.is_in_front = false;
        with_questions(&mut fake, &[(7, 2, true)]);
        assert_eq!(asked(&fake), None);
        fake.window.state.is_in_front = true;
        with_questions(&mut fake, &[]);
        with_questions(&mut fake, &[(8, 2, true)]);
        assert_eq!(asked(&fake), Some(8));
        // The next one waits behind it.
        with_questions(&mut fake, &[(8, 2, true), (9, 2, true)]);
        assert_eq!(asked(&fake), Some(8));
    }

    #[test]
    fn a_question_takes_no_key_from_who_types_in_its_pane() {
        let mut fake = Fake::empty();
        with_questions(&mut fake, &[]);
        fake.window
            .update(|s, tx| s.does(Did::Text("l".to_owned()), tx));
        with_questions(&mut fake, &[(5, 2, true)]);
        assert_eq!(asked(&fake), None);
        with_questions(&mut fake, &[]);
        fake.key(kea_term::Key::ENTER);
        // The next key is for the leader.
        fake.window.state.hears = Hears::Leader(Leader::Waits(Vec::new()));
        with_questions(&mut fake, &[(6, 2, true)]);
        assert_eq!(asked(&fake), None);
        with_questions(&mut fake, &[]);
        fake.window.state.hears = Hears::Leader(Leader::Off);
        with_questions(&mut fake, &[(7, 2, true)]);
        assert_eq!(asked(&fake), Some(7));
    }

    #[test]
    fn escape_says_no_and_a_click_beside_a_question_lets_it_wait() {
        let mut fake = Fake::empty();
        with_questions(&mut fake, &[(5, 2, false), (6, 1, false)]);
        fake.called();
        fake.presses("^a");
        assert_eq!(asked(&fake), Some(5));
        // Nothing shows before the question is here, but what one types meanwhile is for it.
        fake.frame();
        fake.writes("ab");
        let panel = fake.window.state.panel().unwrap();
        assert_eq!(panel.field_text(), "ab");
        fake.mouse((5.0, 5.0), (5.0, 5.0));
        assert_eq!(asked(&fake), None);
        assert!(fake.called().iter().all(|(name, _)| *name != "pick.answer"));
        // The next key goes on to the other one, and then comes back.
        fake.presses("^a");
        assert_eq!(asked(&fake), Some(6));
        fake.window.state.close_panel();
        fake.presses("^a");
        assert_eq!(asked(&fake), Some(5));
        fake.called();
        fake.system_key(rune::Key::Escape);
        assert_eq!(asked(&fake), None);
        let no = json!({ "question": 5, "no": true });
        assert_eq!(fake.called(), [("pick.answer", no)]);
        // Somebody answered it elsewhere. Who types here now does not type into the pane.
        fake.presses("^a");
        assert_eq!(asked(&fake), Some(5));
        with_questions(&mut fake, &[]);
        assert_eq!(asked(&fake), Some(5));
        fake.called();
        fake.system_key(rune::Key::Escape);
        assert_eq!((asked(&fake), fake.called()), (None, vec![]));
    }

    fn picks(file: &str, machine: At) -> Choice {
        Choice::Edit(Edit {
            machine,
            file: Text::Utf8(file.to_owned()),
            line: None,
            column: None,
            row: None,
            is_split: false,
        })
    }

    fn edits(pane: u64, file: &str) -> (&'static str, Value) {
        let args = json!({ "pane": pane, "file": file, "reuse": true });
        ("pane.edit", args)
    }

    #[test]
    fn a_file_comes_into_the_empty_pane_that_asked_for_it() {
        let mut fake = asking();
        fake.presses("o");
        assert!(fake.window.state.searches().is_some());
        // Esc goes back to the list, where a letter chooses again.
        fake.system_key(rune::Key::Escape);
        assert!(fake.window.state.searches().is_none());
        assert!(fake.window.state.asks());
        assert_eq!(fake.called(), []);
        // The last line does the same, also in a pane without the keys.
        focus_is(&mut fake, 1);
        fake.press("opens-o");
        assert!(fake.window.state.searches().is_some());
        fake.called();
        fake.window
            .update(|s, tx| s.pick(picks("/shop/a.rs", HERE), tx));
        assert_eq!(fake.called(), [edits(3, "/shop/a.rs")]);
        // What one types before the file is there is for the editor, and chooses nothing.
        fake.types("c");
        fake.has_editor(shop(&[3], &[]), 3);
        fake.did(json!({ "pane": 3 }));
        assert_eq!(fake.called(), []);
        assert!(fake.window.state.empty.is_none());
        assert!(!fake.window.state.order.waits());
    }

    #[test]
    fn the_files_of_the_window_open_on_its_own_machine() {
        let settings = "/me/.config/kea-dev/settings.toml";
        let keys = "/me/.config/kea-dev/keys.toml";
        let act = |fake: &mut Fake, action| {
            fake.window.update(|s, tx| s.pick(Choice::Act(action), tx));
        };
        let mut fake = fake_shop();
        fake.called();
        act(&mut fake, Action::SettingsFile);
        assert_eq!(fake.called(), [edits(1, settings)]);

        // From a pane of another machine, whose file would not count.
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        fake.called();
        fake.other_called();
        act(&mut fake, Action::Keys);
        assert!(fake.other_called().1.is_empty());
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(10))));
        assert_eq!(fake.called().last(), Some(&edits(1, keys)));

        // Without a project here, their folder becomes one.
        let mut fake = Fake::empty();
        fake.has(vec![]);
        act(&mut fake, Action::SettingsFile);
        assert_eq!(fake.called(), opens("/me/.config/kea-dev"));
        fake.has_empty(vec![project(1, "kea-dev", vec![tab(10, &[7])])], &[7]);
        fake.did(json!({ "project": 1, "tab": 10 }));
        assert_eq!(fake.called(), [edits(7, settings)]);
    }

    #[test]
    fn an_empty_pane_of_another_machine_is_filled_there_and_its_keys_stay_there() {
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        let mut empty = tab(10, &[1]);
        empty.layout = pane(1);
        fake.other_is(pc_work(vec![project(1, "bar", vec![empty])]));
        fake.window.update(|s, tx| s.click(PC, None, tx));
        fake.presses("trm");
        assert_eq!(fake.other_called().1, ["pane.start"]);
        fake.refuses();
        fake.key(ESC);
        // Away: nothing can start, and the pane says so.
        fake.other_away();
        fake.waits_for(1.0);
        fake.presses("t");
        assert!(fake.other_called().1.is_empty());
        assert!(fake.window.state.asks());
        assert_eq!(fake.called(), []);
        assert_eq!(typed_here(&mut fake), "");
    }

    impl Fake {
        fn has_text(&self, says: &str) -> bool {
            let all = self.window.elements();
            let mut texts = all.iter().filter_map(|one| one.text.as_deref());
            texts.any(|one| one.contains(says))
        }

        fn asks_to_close(&self) -> bool {
            matches!(self.window.state.hears, Hears::Closing(_))
        }

        /// The server closed nothing, because the first pane does this.
        fn keeps(&mut self, pane: u64, why: &str) {
            self.did(json!({ "closed": "kept", "panes": [pane], "busy": [pane], "why": [why] }));
        }
    }

    /// The tab 10 is shown, and 20 has the panes 3 and 4.
    fn two_tabs() -> Fake {
        let mut fake = Fake::empty();
        let tabs = vec![tab(10, &[1]), tab(20, &[3, 4])];
        fake.has(vec![project(1, "shop", tabs)]);
        fake.frame();
        fake.called();
        fake
    }

    #[test]
    fn the_cross_of_a_tab_closes_all_of_it_and_asks_nothing_when_it_rests() {
        let mut fake = two_tabs();
        fake.press("close-tab-0-20");
        let close = json!({ "pane": 3, "with": [4], "busy": "ask" });
        assert_eq!(fake.called(), [("pane.close", close.clone())]);
        // The one with the keys stays, so they go on there.
        fake.types("a");
        assert_eq!(fake.typed_into(), [1]);
        fake.did(json!({ "closed": "ended" }));
        assert!(!fake.asks_to_close());
        // Half of a double click: the next row can be there by now.
        fake.press("close-tab-0-20");
        assert_eq!(fake.called(), []);
        fake.waits_for(1.0);
        // The middle button does the same.
        let all = fake.window.elements();
        let row = all
            .iter()
            .find(|one| one.key.as_deref() == Some("tab-0-20"));
        let [x, y, _, h] = row.unwrap().rect;
        let (x, y) = (x + 40.0, y + h / 2.0);
        fake.window.pointer_move(x, y);
        fake.frame();
        fake.window.button_down(x, y, rune::PointerButton::Middle);
        fake.frame();
        fake.window.button_up(x, y, rune::PointerButton::Middle);
        fake.frame();
        assert_eq!(fake.called(), [("pane.close", close)]);
    }

    #[test]
    fn enter_never_ends_what_still_runs() {
        let enter = |fake: &mut Fake| fake.gets(rune::Key::Enter, false);
        let mut fake = two_tabs();
        fake.press("close-tab-0-20");
        fake.keeps(3, "runs npm");
        assert!(fake.asks_to_close());
        assert!(fake.has_text("runs npm."));
        // One that was meant for the terminal.
        enter(&mut fake);
        assert!(fake.asks_to_close());
        fake.types("x");
        assert!(fake.typed_into().is_empty());
        fake.waits_for(1.0);
        enter(&mut fake);
        let hide = json!({ "pane": 3, "with": [4] });
        assert_eq!(fake.called(), [("pane.close", hide)]);
        assert!(!fake.asks_to_close());
        fake.did(json!({ "closed": "hidden" }));
        assert!(!fake.has_text("Something still runs"));

        // Escape changes nothing.
        fake.waits_for(1.0);
        fake.press("close-tab-0-20");
        fake.keeps(3, "runs npm");
        fake.gets(rune::Key::Escape, false);
        assert!(!fake.asks_to_close());
        assert_eq!(fake.called(), []);

        fake.waits_for(1.0);
        // To the end by the arrow, with the text that the question named.
        fake.press("close-tab-0-20");
        fake.did(json!({
            "closed": "kept", "panes": [3, 4], "busy": [4], "why": ["has text that is not saved: a.rs"],
            "files": ["a.rs"], "buffers": [7],
        }));
        assert!(fake.has_text("What is not saved is lost"));
        fake.gets(rune::Key::Right, false);
        fake.waits_for(1.0);
        enter(&mut fake);
        let end = json!({
            "pane": 3, "with": [4], "busy": "end", "unsaved": "drop", "buffers": [7], "seen": [4],
        });
        assert_eq!(fake.called(), [("pane.close", end)]);
        // More is not saved by now: it asks again.
        fake.did(json!({
            "closed": "kept", "panes": [3, 4], "busy": [4], "why": ["has text that is not saved: b.rs"],
            "files": ["b.rs"], "buffers": [8],
        }));
        assert!(fake.has_text("b.rs"));
    }

    #[test]
    fn the_cross_of_a_helper_closes_its_terminals_and_no_other_agent_of_the_tab() {
        let mut fake = Fake::empty();
        let tabs = vec![tab(10, &[1]), tab(20, &[2, 3, 4])];
        fake.has(vec![project(1000, "shop", tabs)]);
        let does = |pane: u64| json!({ "from": 1, "state": "working", "pane": pane });
        fake.has_tasks(&[(1, does(2), 0), (2, does(4), 0)]);
        fake.called();
        let mut closes = |pane| {
            let what = Closes::Agent(HERE.on(PaneId(pane)));
            fake.window.update(|s, tx| s.close_for_good(what, tx));
            fake.called()
        };
        let close = |panes: Value| {
            let mut args = panes;
            args["busy"] = json!("ask");
            [("pane.close", args)]
        };
        assert_eq!(closes(2), close(json!({ "pane": 2, "with": [3] })));
        assert_eq!(closes(4), close(json!({ "pane": 4 })));
    }

    #[test]
    fn a_hidden_agent_can_only_end_or_stay() {
        let mut fake = Fake::empty();
        let mut shop = project(1, "shop", vec![tab(10, &[1])]);
        shop.hidden = hidden(&[5]);
        fake.has(vec![shop]);
        fake.called();
        let what = Closes::Agent(HERE.on(PaneId(5)));
        fake.window.update(|s, tx| s.close_for_good(what, tx));
        assert_eq!(
            fake.called(),
            [("pane.close", json!({ "pane": 5, "busy": "ask" }))]
        );
        fake.keeps(5, "is working");
        assert!(fake.has_text("It is working."));
        assert!(!fake.has_text("Keep it running"));
        fake.waits_for(1.0);
        fake.gets(rune::Key::Enter, false);
        assert!(!fake.asks_to_close());
        assert_eq!(fake.called(), []);
    }

    #[test]
    fn keys_wait_while_the_pane_that_has_them_closes() {
        let mut fake = two_tabs();
        let act = |fake: &mut Fake, action| {
            fake.window.update(|s, tx| s.act(action, tx));
            fake.called()
        };
        let closed = act(&mut fake, Action::CloseTab);
        assert_eq!(
            closed,
            [("pane.close", json!({ "pane": 1, "busy": "ask" }))]
        );
        fake.types("ls");
        assert!(fake.typed_into().is_empty());
        fake.keeps(1, "is working");
        assert!(fake.asks_to_close());
        // They were for the pane that comes next, and there is none.
        fake.gets(rune::Key::Escape, false);
        fake.waits_for(1.0);
        assert!(fake.typed_into().is_empty());
        fake.types("b");
        assert_eq!(fake.typed_into(), [1]);
    }

    #[test]
    fn a_project_goes_at_once_when_nothing_is_open_and_else_the_question_counts() {
        let mut fake = Fake::empty();
        let tabs = vec![tab(10, &[1]), tab(20, &[3])];
        fake.has(vec![project(1000, "shop", tabs), project(2, "bar", vec![])]);
        fake.has_tasks(&[
            (1, json!({ "state": "next" }), 0),
            (2, json!({ "state": "next" }), 0),
        ]);
        fake.called();
        // A click for a new tab never lands on the cross beside it.
        let all = fake.window.elements();
        let rect = |key: &str| {
            let one = all.iter().find(|one| one.key.as_deref() == Some(key));
            one.unwrap().rect
        };
        let ([plus, _, wide, _], cross) = (rect("new-tab-0-2"), rect("close-project-0-2"));
        assert!(plus + wide <= cross[0]);
        // One that is removed does not come back, so the question always comes. An archived one does.
        fake.press("close-project-0-2");
        let ask = json!({ "project": 2, "open": "ask" });
        assert_eq!(fake.called(), [("project.remove", ask)]);
        fake.did(json!({ "panes": [], "busy": [], "why": [] }));
        assert!(fake.has_text("Remove bar?") && fake.has_text("Archive"));
        fake.gets(rune::Key::Escape, false);
        let archive = |s: &mut Window, tx: &mut Tx| {
            s.close_for_good(Closes::Archive(HERE.on(ProjectId(2))), tx);
        };
        fake.window.update(archive);
        assert_eq!(
            fake.called(),
            [("project.archive", json!({ "project": 2 }))]
        );
        fake.did(json!({ "waits": "bar is archived, but not yet on pc" }));
        fake.frame();
        assert!(fake.has_text("not yet on pc"));
        fake.waits_for(1.0);
        fake.press("close-project-0-1000");
        let ask = json!({ "project": 1000, "open": "ask" });
        assert_eq!(fake.called(), [("project.remove", ask)]);
        fake.did(json!({ "busy": [3], "why": ["is working"] }));
        for says in [
            "Close 2 tabs and remove shop?",
            "is working.",
            "Its tasks (2 open), notes, and saved conversations are deleted for good. Folders that you added stay.",
        ] {
            assert!(fake.has_text(says), "{says}");
        }
        assert!(!fake.has_text("Deleted too"));
        fake.waits_for(1.0);
        fake.gets(rune::Key::Enter, false);
        assert_eq!(fake.called(), []);
        fake.press("close-project-0-1000");
        let others = "57 other files in ~/kea/shop";
        fake.did(json!({ "panes": [1, 3], "busy": [3], "why": ["is working"], "others": others }));
        assert!(fake.has_text("Deleted too: 57 other files in ~/kea/shop."));
        // The second half of a double click falls beside the question.
        fake.mouse((500.0, 640.0), (500.0, 640.0));
        assert!(fake.asks_to_close());
        fake.waits_for(1.0);
        fake.system_key(rune::Key::Tab);
        fake.system_key(rune::Key::Tab);
        fake.gets(rune::Key::Enter, false);
        let end = json!({
            "project": 1000, "open": "end", "panes": [1, 3], "seen": [3], "delete_all_data": true,
        });
        assert_eq!(fake.called(), [("project.remove", end)]);
        // Another tab opened since: the new question counts it.
        let tabs = vec![tab(10, &[1]), tab(20, &[3]), tab(30, &[4])];
        fake.has(vec![project(1000, "shop", tabs)]);
        fake.did(json!({ "panes": [1, 3, 4], "busy": [3], "why": ["is working"] }));
        assert!(fake.has_text("Close 3 tabs and remove shop?"));
    }

    #[test]
    fn the_question_for_remove_can_archive_and_an_archived_project_comes_back_from_the_panel() {
        let mut fake = Fake::empty();
        fake.has(vec![project(1000, "shop", vec![tab(10, &[1])])]);
        fake.has_tasks(&[(1, json!({ "state": "next" }), 0)]);
        fake.press("close-project-0-1000");
        fake.called();
        fake.did(json!({ "panes": [1], "busy": [1], "why": ["is working"] }));
        fake.waits_for(1.0);
        fake.system_key(rune::Key::Tab);
        fake.gets(rune::Key::Enter, false);
        // What the person read in the question counts here too.
        let end = json!({ "project": 1000, "open": "end", "panes": [1], "seen": [1] });
        assert_eq!(fake.called(), [("project.archive", end)]);
        // Another one began to work since. Now the question is about this only.
        fake.did(json!({ "panes": [1, 2], "busy": [2], "why": ["is working"] }));
        assert!(fake.has_text("Close 1 tab and archive shop?"));
        assert!(fake.has_text("Its notes, tasks, and conversations stay."));
        assert!(!fake.has_text("deleted for good"));
        fake.gets(rune::Key::Escape, false);

        let archived = Project {
            stage: kea_client::Stage::Archived,
            ..project(1000, "shop", vec![])
        };
        let work = Work {
            projects: vec![project(2, "bar", vec![tab(20, &[3])])],
            archived: vec![archived],
            ..Work::default()
        };
        fake.server.send_replace(Server::Known(Arc::new(work)));
        fake.frame();
        assert!(!fake.has_text("shop"));
        fake.window.update(|s, tx| s.act(Action::Archived, tx));
        fake.frame();
        assert!(fake.has_text("shop"));
        fake.gets(rune::Key::Enter, false);
        assert_eq!(
            fake.called(),
            [("project.unarchive", json!({ "project": 1000 }))]
        );
    }

    #[test]
    fn the_person_hears_what_stays_open_and_which_computer_was_not_asked() {
        let mut fake = two_tabs();
        fake.press("close-tab-0-20");
        // One of its two panes ended by itself, and the server closed nothing.
        fake.called();
        let gone = Refused {
            reason: Reason::NoSuchPane,
            ..no()
        };
        fake.waits.pop().unwrap().send(Err(gone)).unwrap();
        fake.frame();
        fake.frame();
        assert!(fake.has_text("the rest is still open"));

        let mut fake = Fake::two();
        let shared = |mut project: Project| {
            project.place = kea_client::Place::Cloud { id: "a".into() };
            project
        };
        fake.has(vec![shared(project(1, "shop", vec![]))]);
        fake.other_is(Server::Known(Arc::new(Work {
            projects: vec![shared(project(1, "shop", vec![]))],
            ..Work::default()
        })));
        fake.other_away();
        fake.called();
        fake.press("close-project-0-1");
        let ask = json!({ "project": 1, "open": "ask" });
        assert_eq!(fake.called(), [("project.remove", ask)]);
        fake.did(json!({ "panes": [], "busy": [], "why": [] }));
        assert!(fake.has_text("“pc” is away"));
    }

    #[test]
    fn a_row_of_another_computer_closes_there_and_has_no_cross_while_it_is_away() {
        let mut fake = Fake::two();
        fake.other_called();
        fake.press("close-tab-1-10");
        assert_eq!(fake.other_called().1, ["pane.close"]);
        assert_eq!(fake.called(), []);
        fake.other_away();
        let all = fake.window.elements();
        let has = |key: &str| all.iter().any(|one| one.key.as_deref() == Some(key));
        assert!(has("tab-1-10") && has("close-tab-0-10"));
        assert!(!has("close-tab-1-10") && !has("close-project-1-1"));
    }
}
