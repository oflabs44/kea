//! The window: it draws the sidebar and the panes of a tab, and gives the keys to the pane that has the
//! focus.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use kea_client::{
    Content, Direction, Layout, Life, PaneId, Profile, ProgramStatus, Project, Reported, Tab, TabId,
};
use rune::text::{advance, measure};
use rune::{
    Anim, App, AppSpec, Cursor, Cx, Drag, El, HelpLook, Icon, Ime, KeyEvent, KeyboardDispatch,
    Phase, ResizeSync, Titlebar, Tx, WakeKey, WheelEvent, col, el, icon, row, spacer, text,
};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use crate::agent::{self, Sign};
use crate::choice::{self, Ask, New, Place, Then as Opening};
use crate::command::Action;
use crate::draw::rgb;
use crate::footer;
use crate::keys::{Typed, typed};
use crate::layout::{self, Border, Move, Places, Rect, Room, TITLE, has, place};
use crate::leader::{self, Leader, Press, Then};
use crate::link::{Answer, Server, Wake, Want, Work, about, clean};
use crate::machine::{self, At, HERE, Machine, On, works};
use crate::order::{Did, End, Order, Taken, To};
use crate::pane::{Contact, Encode, INPUT_DROPPED, Pane};
use crate::panel::{Choice, Lists, Panel};
use crate::shortcuts::{self, Read, Shortcuts};
use crate::sidebar::{self, Folded, Shimmer, Sidebar, Waiting};
use crate::terminal::{Shows, Terminal};
use crate::theme::{FONTS, Theme};

/// The rows for one notch of a wheel.
const NOTCH: f32 = 3.0;
/// A cursor that blinks stays on so long after a key, and then so long off and on, in seconds.
const STAYS: f64 = 0.6;
const BLINK: f64 = 0.53;

/// A frame waits so long for the answer of the program to a key. Without this, a frame with nothing new
/// comes first, and the answer waits for the one after it.
const ANSWER: Duration = Duration::from_millis(8);
/// The window says that it connects only after this time, in seconds. Mostly it has done so before.
const SLOW: f64 = 0.3;
/// The smallest window. A desktop that tiles its windows can make it narrower, and then the panes get all
/// of it, without the sidebar.
const LEAST: (f32, f32) = (480.0, 320.0);

/// Of the design (`docs/design/app.js`).
static CROSS: Icon = Icon::svg(
    "cross",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m4 4 8 8M12 4l-8 8"/></svg>"#,
);

/// Between the name of a pane and what says that it is zoomed.
const ZOOMED: f32 = 14.0;

/// The timer for the footer's next minute, and for the keys that wait.
const MINUTE: WakeKey = WakeKey::new(1);
const ORDER: WakeKey = WakeKey::new(2);

pub struct Window {
    /// This one first.
    machines: Vec<Machine>,
    theme: Theme,
    shown: Shown,
    pub folded: Folded,
    /// A person can take it away.
    has_sidebar: bool,
    /// Of each tab that has a zoomed pane.
    zooms: HashMap<On<TabId>, Zoom>,
    /// In seconds since 1970, as the footer counts.
    time: u64,
    /// The person's own folder, for the footer.
    home: Option<PathBuf>,
    shortcuts: Shortcuts,
    /// The keys file, each time that it changed.
    reads: mpsc::Receiver<Read>,
    hears: Hears,
    clicked: Clicked,
    order: Order,
    /// The place of a new pane. While there is one, it has the keys, and no pane has them.
    new: New,
    moving: Moving,
    /// The panes of the tab that have a terminal.
    terminals: Vec<Terminal>,
    /// The size of the window, and the pixels of a point. `None` until the first layout.
    size: Option<((f32, f32), f32)>,
    /// Text that an input method has not finished. Empty: none.
    composed: String,
    /// The last key, on the clock of the window. The cursor blinks from here.
    typed_at: f64,
    is_lit: bool,
    /// A machine that still connects has done so for [`SLOW`].
    is_slow: bool,
}

/// The tab that the window shows. This is of the window alone: another one can show another tab.
/// `With` and `First` become `Tab` when there is such a tab. When it goes, `Tab` becomes the one that takes
/// its place in the project, or `First`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    /// The one that has this pane.
    With(On<PaneId>),
    /// The first one that there is, on the first machine that has one.
    First,
    /// The first one of this machine, whose last tab went. Never one of another machine by itself.
    FirstOf(At),
    Tab(On<TabId>),
}

impl Shown {
    fn machine(self) -> At {
        match self {
            Shown::With(pane) => pane.machine,
            Shown::First => HERE,
            Shown::FirstOf(at) => at,
            Shown::Tab(tab) => tab.machine,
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
        if machine.server == Server::Connecting {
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

/// What hears a key before the program does. The leader opens the panel, and a choice there, Esc, or a
/// click elsewhere leads back.
enum Hears {
    Leader(Leader),
    Panel(Box<Panel>),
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

/// The pane that a person clicked. The window gives it the focus at once, and does not listen to what
/// the server says of the focus until it has the answer. Else keys could go to the pane before.
enum Clicked {
    No,
    Sent(On<PaneId>, Answer),
}

/// Until the window closes. It begins with the tab that has this pane, or with the first one. `machine`: that
/// of the pane, by its name in the settings. Without it, this one.
pub fn run(profile: Profile, machine: Option<&str>, pane: Option<PaneId>) -> Result<(), String> {
    let mut spec = AppSpec::without_init("Kea", (1000.0, 660.0), view);
    spec.poll = Some(poll);
    spec.fonts = FONTS;
    spec.min_size = Some(LEAST);
    // A key goes to the program when it comes, and not with the next frame.
    let app = App::new(spec).keyboard_dispatch(KeyboardDispatch::Immediate);
    // On a Mac, Rune else draws inside the resize that a window manager makes, and the system shows that
    // frame only after the event. A second resize before that can wait a second for a free drawable.
    let app = app.resize_sync(ResizeSync::Off);
    // On a Mac, the window has no bar of the system, and its buttons are at the top of the sidebar. A
    // desktop that draws the frame itself, such as Hyprland, keeps its own.
    let app = app.titlebar(Titlebar::new(TITLE).traffic_lights(14.0, 12.0));
    let handle = app.handle();
    let wake: Wake = Arc::new(move || {
        handle.update_urgent(|_, _| {});
    });
    let (read, reads) = shortcuts::follow(&profile, wake.clone())?;
    let shortcuts = Shortcuts::new(read);
    let machines = machine::open(profile, &wake)?;
    let at = match machine {
        None => HERE,
        Some(name) => {
            // Another one can have the name of this one.
            let mut others = machines.iter().skip(1);
            let at = others.position(|machine| machine.name == name);
            At(1 + at.ok_or_else(|| format!("no machine '{name}' is in the settings"))?)
        }
    };
    let window = Window::new(
        machines,
        pane.map_or(Shown::First, |pane| Shown::With(at.on(pane))),
        shortcuts,
        reads,
    );
    #[cfg(feature = "timing")]
    let app = crate::timing::watch(app);
    // Rune reads arguments of its own if it gets none here.
    app.args([])
        .with_state(window)
        .on_key_capture(on_key)
        .on_ime(on_ime)
        // Else a key after the way back to the window would still be Kea's.
        .on_focus(|s: &mut Window, has: bool, _: &mut Tx| {
            #[cfg(all(feature = "timing", target_os = "linux"))]
            crate::timing::press::system::focus(has);
            // An open panel stays.
            if !has && matches!(s.hears, Hears::Leader(_)) {
                s.hears = Hears::Leader(Leader::Off);
            }
        })
        .run();
    Ok(())
}

/// Takes what is new, before each frame. So a program that writes a lot costs one update for each
/// frame.
fn poll(s: &mut Window, now: f64, tx: &mut Tx) -> bool {
    // Before the state: the link gives the state first and the answer after it. An answer that is
    // taken with the state of before would give the keys to the old pane for a frame.
    let shown = s.shown;
    let ended = s.order.settle(now);
    let mut is_new = s.settle() || ended.is_some();
    while let Ok(read) = s.reads.try_recv() {
        s.take_keys(read);
        is_new = true;
    }
    for at in (0..s.machines.len()).map(At) {
        let server = {
            // `Receiver::has_changed` would miss the last words of a connection that ended.
            let server = s.machines[at.0].link.server.borrow_and_update();
            server.has_changed().then(|| server.clone())
        };
        is_new |= server.is_some();
        if let Some(server) = server {
            s.follow(at, server, now);
        }
    }
    if let Some((end, kept)) = ended {
        s.arrive(end, kept, tx);
    }
    s.reveal(shown, tx);
    let (changed, next) = s.order.look(now);
    is_new |= changed;
    if let Some(next) = next {
        tx.wake_at_key(ORDER, next);
    }
    let ending = s.ending();
    for terminal in &mut s.terminals {
        is_new |= terminal.take();
        let (changed, next) = terminal.wait(ending.contains(&terminal.id), now);
        is_new |= changed;
        if let Some(next) = next {
            tx.wake_at(next);
        }
    }
    let blinks = s.focused().is_some_and(Terminal::blinks);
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
    let connects = servers.any(|server| *server == Server::Connecting);
    if connects && now < SLOW {
        tx.wake_at(SLOW);
    }
    let was_slow = std::mem::replace(&mut s.is_slow, connects && now >= SLOW);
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
fn cell(theme: &Theme) -> (f32, f32) {
    let (_, height) = measure("M", &[], theme.mono, None);
    (advance("M", theme.mono), height)
}

fn at(place: Rect) -> El {
    el().absolute(place.x, place.y).size(place.w, place.h)
}

/// The place of the panes in a window of this size: above the footer, and beside the sidebar, where there
/// is room for it.
fn beside((w, h): (f32, f32), has_sidebar: bool) -> Rect {
    let x = match has_sidebar && w >= LEAST.0 {
        true => sidebar::WIDTH,
        false => 0.0,
    };
    Rect {
        x,
        y: 0.0,
        w: w - x,
        h: (h - footer::HEIGHT).max(0.0),
    }
}

/// Where a title begins beside the buttons of the window, which end here. As in the design.
fn beside_buttons(end: f32) -> f32 {
    end + 16.0
}

fn title_left(buttons: (f32, f32)) -> f32 {
    match buttons.0 > 0.0 {
        true => beside_buttons(buttons.0),
        false => 12.0,
    }
}

/// The title bar of a pane, still empty. `buttons`: what those of the window take of it, at the left and the
/// right end.
pub fn bar(buttons: (f32, f32), theme: &Theme) -> El {
    row()
        .w_full()
        .h(TITLE)
        .pl(title_left(buttons))
        .pr(8.0 + buttons.1)
        // The line is not a part of the room.
        .pb(layout::LINE)
        .items_center()
        .border_sides([0.0, 0.0, layout::LINE, 0.0], rgb(theme.line))
}

/// The button at the right end of a title bar.
pub fn cross(label: String, is_active: bool, theme: &Theme) -> El {
    el().key("close")
        .label(label)
        .size(24.0, 24.0)
        .center()
        .radius(6.0)
        .hover_group()
        .hover_fill(rgb(theme.selected))
        // Under the mouse, or when it is the active one.
        .group_opacity(if is_active { 1.0 } else { 0.0 }, 1.0)
        .child(
            icon(&CROSS, 14.0)
                .color(rgb(theme.quiet))
                .group_color(rgb(theme.ink)),
        )
}

fn view(s: &Window, cx: &mut Cx<Window>) -> El {
    let theme = &s.theme;
    // On a Mac, the system draws it.
    cx.help_look(
        HelpLook::system(true)
            .fill(rgb(theme.selected))
            .ink(rgb(theme.ink))
            .font(theme.font)
            .radius(6.0)
            .padding(10.0, 7.0),
    );
    // Else a light desktop gives dark window buttons, on our dark surface.
    cx.caption_color(rgb(theme.ink));
    let (w, h) = cx.window_size();
    let area = beside((w, h), s.has_sidebar);
    // The buttons of the window, where the app has to leave room for them.
    let buttons = cx.chrome_insets();
    let shimmer = Shimmer::new(cx.is_reduced_motion(), cx.unix_ms());
    // The new tab has no row before it is there, and the tab below it does not show.
    let current = s
        .at()
        .filter(|_| !matches!(s.new.at(), Some(Place::Tab(_))));
    let sidebar = (area.x > 0.0).then(|| {
        let sidebar = Sidebar {
            sections: sidebar::sections(&s.machines, current, &s.folded, s.is_slow, s.time),
            has_top: buttons.height > 0.0,
            height: area.h,
            shimmer,
        };
        let place = Rect {
            x: 0.0,
            w: sidebar::WIDTH,
            ..area
        };
        at(place).child(sidebar.view(theme))
    });
    let footer = Rect {
        x: 0.0,
        y: area.h,
        w,
        h: footer::HEIGHT,
    };
    let over = match &s.hears {
        Hears::Leader(Leader::Waits(before)) => {
            Some(leader::hints(&s.shortcuts.keys, before, (w, h), theme))
        }
        Hears::Leader(Leader::Off | Leader::Ended) => None,
        Hears::Panel(panel) => Some(panel.view((w, h), theme)),
    };
    let window = el()
        .w_full()
        .h_full()
        .clip_x()
        .clip_y()
        // A terminal does not fade between two screens, and a pane is there at once.
        .instant_changes()
        .hover_motion_within(Anim::INSTANT, Anim::INSTANT)
        .fill(rgb(theme.surface))
        .on_layout_tx(fit)
        .children(sidebar)
        .child(at(footer).child(s.footer().w_full().h_full()));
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
    let new = |place: Rect| {
        let (opens, waits) = (&s.shortcuts.keys.opens, s.order.says());
        let new = choice::view(
            &s.new,
            opens,
            waits,
            (place.w, place.h),
            taken(&place),
            theme,
        );
        at(place).children(new)
    };
    // With no sidebar, a Mac's window moves by the place around its buttons.
    let handle = (area.x == 0.0 && buttons.leading > 0.0).then(|| {
        el().absolute(0.0, 0.0)
            .size(beside_buttons(buttons.leading), TITLE)
            .window_drag()
    });
    if let Some(Place::Tab(_)) = s.new.at() {
        return window.child(new(area)).children(handle).children(over);
    }
    let Some(layout) = s.layout() else {
        let says = s
            .says()
            .map(|says| text(says).font(theme.font).color(rgb(theme.quiet)));
        return window
            .child(at(area).px(24.0).center().children(says))
            .children(over);
    };
    let mut places = s.zoomed(place(&layout, area), area);
    let room = s.room(&mut places);
    let shows = Shows {
        theme,
        cell: cell(theme),
        // Else an input method would still write into the terminal.
        has_keys: cx.window_focused() && over.is_none() && room.is_none(),
        is_lit: s.is_lit,
        composed: &s.composed,
        shimmer,
    };
    let panes = places.panes.iter();
    let panes = panes.map(|(pane, place)| {
        at(*place)
            .child(s.pane(pane, place.w, taken(place), &shows))
            .key(format!("pane-{}-{}", s.shown.machine().0, pane.id.0))
    });
    let borders = places.borders.iter();
    let lines = borders.map(|border| border.line);
    let lines = lines.chain(room.as_ref().and_then(|room| room.line));
    let lines = lines.map(|line| at(line).fill(rgb(theme.line)));
    // An only pane is the active one without a sign.
    let active = (places.panes.iter())
        .find(|(pane, _)| Some(s.on(pane)) == s.focus() && !places.borders.is_empty());
    let active = match &room {
        Some(room) => Some(room.at),
        None => active.map(|(_, place)| *place),
    };
    let active =
        active.map(|place| at(layout::frame(place)).border(layout::LINE, rgb(theme.active)));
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
        .children(room.map(|room| new(room.at)))
        .children(handle)
        .children(lines)
        .children(active)
        .children(grabs)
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
    let press = Press {
        event,
        is_repeat: tx.key_repeat(),
        takes_text: s.takes_text(tx.clock()),
    };
    let leader = match &s.hears {
        Hears::Leader(leader) => leader.clone(),
        // The key that opened it is still held.
        Hears::Panel(panel)
            if press.is_repeat && panel.is_empty() && matches!(event.key, rune::Key::Text(_)) =>
        {
            return true;
        }
        Hears::Panel(_) => Leader::Off,
    };
    let (leader, then) = leader.press(press, &s.shortcuts.keys);
    // Only the keys of the window close the panel. The others are for its text field.
    if matches!(s.hears, Hears::Panel(_)) && then == Then::Program {
        return false;
    }
    s.hears = Hears::Leader(leader);
    match then {
        Then::Program => {}
        // The system still gets its own, such as Cmd+Q.
        Then::Nothing => return !event.mods.logo,
        Then::Act(action) => {
            s.does(Did::Chose(Choice::Act(action)), tx);
            return true;
        }
    }
    match typed(event) {
        None => return false,
        Some(Typed::Copy) => {}
        Some(Typed::Paste) => {
            // The clipboard can be late, and the person elsewhere by then.
            let to = |s: &Window| (s.focus(), s.new.at());
            let (machine, before) = (s.shown.machine(), (!s.order.waits()).then(|| to(s)));
            tx.read_clipboard(move |s: &mut Window, content, tx| {
                let text = content.text();
                if s.shown.machine() != machine || before.is_some_and(|before| before != to(s)) {
                    s.complain(INPUT_DROPPED);
                } else if !text.is_empty() {
                    s.does(Did::Paste(text.to_owned()), tx);
                }
            });
        }
        Some(Typed::Text(text)) => s.does(Did::Text(text), tx),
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
        machines: Vec<Machine>,
        shown: Shown,
        shortcuts: Shortcuts,
        reads: mpsc::Receiver<Read>,
    ) -> Window {
        Window {
            shortcuts,
            reads,
            machines,
            theme: Theme::default(),
            shown,
            folded: Folded::default(),
            has_sidebar: true,
            zooms: HashMap::new(),
            time: footer::time(),
            home: std::env::home_dir(),
            hears: Hears::Leader(Leader::Off),
            order: Order::Direct,
            new: New::No,
            moving: Moving::No,
            terminals: Vec::new(),
            clicked: Clicked::No,
            size: None,
            composed: String::new(),
            typed_at: 0.0,
            is_lit: true,
            is_slow: false,
        }
    }

    /// `None`: there is nothing to show, and [`Window::says`] has the reason.
    fn tab(&self) -> Option<&Tab> {
        let Shown::Tab(shown) = self.shown else {
            return None;
        };
        // Also as it was last: the panes keep their screens while the machine is away.
        let mut tabs = self.server().last().into_iter().flat_map(|work| tabs(work));
        tabs.find(|tab| tab.id == shown.id)
    }

    /// The same as its ID.
    fn at(&self) -> Option<On<TabId>> {
        self.tab().map(|tab| self.shown.machine().on(tab.id))
    }

    /// Of the machine whose tab the window shows.
    fn server(&self) -> &Server {
        &self.machines[self.shown.machine().0].server
    }

    /// A pane of the shown tab.
    fn on(&self, pane: &kea_client::Pane) -> On<PaneId> {
        self.shown.machine().on(pane.id)
    }

    /// The moments from which the window counts the minutes.
    fn counts_from(&self) -> Vec<u64> {
        let agent = self.agent(self.focus()).and_then(footer::counts_from);
        let away = self
            .machines
            .iter()
            .filter_map(|machine| match machine.server {
                Server::Away { since, .. } => Some(since),
                _ => None,
            });
        agent.into_iter().chain(away).collect()
    }

    /// What the program of this pane says that it does.
    fn agent(&self, pane: Option<On<PaneId>>) -> Option<&Reported> {
        let work = self.machines[pane?.machine.0].server.now()?;
        // Without its screen, nobody knows what the agent does now: the state is of before.
        let terminal = self.terminals.iter().find(|t| Some(t.id) == pane)?;
        if *terminal.contact() != Contact::Showing {
            return None;
        }
        let agent = work
            .statuses
            .iter()
            .find(|agent| Some(agent.pane) == pane.map(|pane| pane.id));
        agent.map(|agent| &agent.reported)
    }

    /// Of the active pane, or of the one that a new pane takes its folder from.
    fn footer(&self) -> El {
        let focus = self.focus();
        let panes = self.tab().map(|tab| place(&tab.layout, Rect::default()));
        let panes = panes.map_or(Vec::new(), |places| places.panes);
        let pane = panes.iter().find(|(pane, _)| Some(self.on(pane)) == focus);
        let at = self.shown.machine();
        let machine = &self.machines[at.0];
        let terminal = self.terminals.iter().find(|t| Some(t.id) == focus);
        let new = self.new.at();
        let has_folder = !matches!(new, Some(Place::Tab(_)));
        let folder = pane.filter(|_| has_folder).and_then(|(pane, _)| {
            let started = std::ffi::OsString::from(pane.folder.clone());
            let reported = terminal.map_or("", Terminal::folder);
            // Nobody knows that of another machine.
            let home = self.home.as_deref().filter(|_| at == HERE);
            footer::folder(reported, &started.to_string_lossy(), &machine.hosts, home)
        });
        let shows = |t: &&Terminal| *t.contact() == Contact::Showing;
        let cursor = terminal.filter(shows).and_then(Terminal::cursor);
        let says = footer::says(self.agent(focus), cursor, self.time);
        let says = says.filter(|_| new.is_none());
        let other = (at != HERE).then(|| (&machine.name[..], machine.server.trouble()));
        footer::view(other, folder, says, self.shortcuts.trouble(), &self.theme)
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
            Server::Connecting => return self.is_slow.then(|| "Connecting…".to_owned()),
        };
        let mut hidden = work.projects.iter().flat_map(|project| &project.hidden);
        Some(match self.shown {
            Shown::With(pane) if hidden.any(|hidden| hidden.pane.id == pane.id) => format!(
                "Pane {0} is hidden. Bring it back with 'kea pane show {0}'.",
                pane.id.0
            ),
            Shown::With(pane) => format!("There is no pane {}.", pane.id.0),
            Shown::First | Shown::FirstOf(_) | Shown::Tab(_) if work.projects.is_empty() => {
                "There is no project. Make one with 'kea project new <name>'.".to_owned()
            }
            Shown::First | Shown::FirstOf(_) | Shown::Tab(_) => {
                match &self.shortcuts.keys.ways(Action::NewTab)[..] {
                    "" => "There is no tab. Open one with 'kea tab new <project>'.".to_owned(),
                    keys => format!("There is no tab. Open one with {keys}."),
                }
            }
        })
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

    /// The person changed the keys file.
    fn take_keys(&mut self, read: Read) {
        self.shortcuts.take(read);
        match &mut self.hears {
            Hears::Panel(panel) => panel.has_keys(&self.shortcuts.keys),
            // The keys so far can mean something else now.
            Hears::Leader(leader @ Leader::Waits(_)) => *leader = Leader::Waits(Vec::new()),
            Hears::Leader(Leader::Off | Leader::Ended) => {}
        }
    }

    /// Takes what the server of this machine says.
    fn follow(&mut self, at: At, server: Server, now: f64) {
        let focus = self.focus();
        let before = std::mem::replace(&mut self.machines[at.0].server, server);
        if let Some(work) = self.machines[at.0].server.now() {
            let tabs: Vec<_> = tabs(work).map(|tab| at.on(tab.id)).collect();
            self.zooms
                .retain(|tab, _| tab.machine != at || tabs.contains(tab));
        }
        let before = before.last().filter(|_| self.shown.machine() == at);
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
        }
        self.keep_zoom();
        if !self.has_place() {
            self.leave();
        }
    }

    /// Whether the place of the new pane is still there.
    fn has_place(&self) -> bool {
        match self.new.at() {
            None => true,
            Some(Place::Beside(tab, pane, _)) => {
                self.at() == Some(tab) && self.panes().contains(&pane.id)
            }
            Some(Place::Tab(project)) => {
                let mut projects = (self.server().last().into_iter()).flat_map(|w| &w.projects);
                self.shown.machine() == project.machine && projects.any(|p| p.id == project.id)
            }
        }
    }

    /// Asks what goes in a new pane here.
    fn ask(&mut self, at: Place) {
        // It belongs to the pane before.
        self.composed.clear();
        self.new = New::Asks(Ask::new(at));
        self.resize();
    }

    /// The place of the new pane goes, and the pane from before has the keys again.
    pub fn leave(&mut self) {
        if self.new.at().is_some() {
            self.new = New::No;
            // Meanwhile, the keys of the tab can have gone to another pane.
            self.keep_zoom();
            self.resize();
        }
    }

    /// The name of the machine of this place, when it is another one.
    fn elsewhere(&self, at: Place) -> Option<&str> {
        let machine = at.machine();
        (machine != HERE).then(|| &self.machines[machine.0].name[..])
    }

    /// Somebody clicked in the place of the new pane, beside the list.
    pub fn stay(&mut self) {
        self.hears = Hears::Leader(Leader::Off);
    }

    /// Starts the entry with this letter in the new pane.
    pub fn open(&mut self, key: char, tx: &mut Tx) {
        let New::Asks(Ask { at, .. }) = self.new else {
            return;
        };
        let mut entries = self.shortcuts.keys.opens.iter();
        let Some(entry) = entries.find(|entry| entry.key == key) else {
            return;
        };
        let (command, to, mut args) = match at {
            Place::Beside(_, pane, side) => {
                let mut args = about(pane.id);
                args.insert("direction".to_owned(), json!(side));
                ("pane.split", To::NewPane, args)
            }
            Place::Tab(project) => {
                let args = Map::from_iter([("project".to_owned(), json!(project.id))]);
                ("tab.new", To::NewTab, args)
            }
        };
        if let Some(program) = &entry.command {
            args.insert("program".to_owned(), json!(program));
        }
        // The letter can still be held, and its repeats are not for the program.
        self.hears = Hears::Leader(Leader::Ended);
        let machine = at.machine();
        let is_connected = self.machines[machine.0].server.now().is_some();
        let answer = is_connected.then(|| self.call(command, machine, None, args));
        self.new = match answer.flatten() {
            Some(answer) => {
                self.wait(to, machine, Some(answer), tx);
                let had = self.panes();
                New::Starts { at, key, had }
            }
            None => New::Asks(Ask::again(
                at,
                format!("{} did not start: Not connected.", entry.name),
                &[],
                tx.clock(),
            )),
        };
    }

    /// Somebody clicked this tab, or a pane in it.
    pub fn click(&mut self, tab: On<TabId>, pane: Option<On<PaneId>>, tx: &mut Tx) {
        self.hears = Hears::Leader(Leader::Off);
        if self.order.click(tab.machine) {
            self.complain(INPUT_DROPPED);
        }
        self.does(Did::Chose(Choice::Show(tab, pane)), tx);
    }

    /// All that a person types or chooses comes here. It happens now, or in its order when the keys
    /// wait for another pane.
    fn does(&mut self, did: Did, tx: &mut Tx) {
        // The panel is of the window, and the next keys are for its field.
        if let Did::Chose(Choice::Act(action @ (Action::Find | Action::Hidden))) = did {
            return self.act(action, tx);
        }
        let did = match self.order.take(did) {
            Taken::Now(did) => did,
            Taken::Kept => return,
            Taken::Dropped => return self.complain(INPUT_DROPPED),
        };
        if let New::Asks(ask) = &mut self.new
            && !matches!(did, Did::Chose(_))
        {
            return match ask.hears(&did, &self.shortcuts.keys.opens, tx.clock()) {
                Opening::Stays => {}
                Opening::Closes => self.leave(),
                Opening::Starts(key) => self.open(key, tx),
            };
        }
        match did {
            Did::Text(text) => self.send(Box::new(|_| Ok(text.into_bytes())), tx),
            Did::Paste(text) => self.send(Box::new(move |screen| screen.paste(&text)), tx),
            Did::Key(key) => self.send(Box::new(move |screen| screen.press(&[key])), tx),
            Did::Chose(choice) => match choice {
                Choice::Show(tab, pane) => self.go(tab, pane, tx),
                Choice::BringBack(pane) => self.bring_back(pane, tx),
                Choice::Act(action) => self.act(action, tx),
            },
        }
    }

    /// The keys wait no longer: they go to where `end` says, and what was kept goes there too. With an
    /// action in it that makes them wait again, the rest waits for that one.
    fn arrive(&mut self, end: End, kept: Vec<Did>, tx: &mut Tx) {
        let is_there = match end {
            End::Refused(refused) => {
                match self.new {
                    New::Starts { at, key, .. } => {
                        let mut entries = self.shortcuts.keys.opens.iter();
                        // The words of the server do not say which one.
                        let why = match entries.find(|entry| entry.key == key) {
                            Some(entry) => choice::why(entry, &refused, self.elsewhere(at)),
                            None => clean(&refused.why),
                        };
                        self.new = New::Asks(Ask::again(at, why, &kept, tx.clock()));
                    }
                    // Its place is gone, and no other one says it.
                    New::No if !kept.is_empty() => self.complain(&clean(&refused.why)),
                    New::No | New::Asks(_) => {}
                }
                return;
            }
            // Another pane never gets what was meant for this one.
            End::Goes(machine, tab, pane) => {
                if let Some(tab) = tab.or(self.at()) {
                    self.go(tab, pane, tx);
                }
                self.shown.machine() == machine
                    && tab.is_none_or(|id| self.at() == Some(id))
                    && pane.is_none_or(|id| self.focus() == Some(id))
            }
            // Nobody knows if it starts. When it does, the pane is there by itself.
            End::Late | End::Lost => {
                self.leave();
                false
            }
        };
        if is_there {
            kept.into_iter().for_each(|did| self.does(did, tx));
        } else if !kept.is_empty() {
            self.complain(INPUT_DROPPED);
        }
    }

    /// Says in the active pane what went wrong.
    fn complain(&mut self, why: &str) {
        if let Some(terminal) = self.focused() {
            terminal.trouble()(why.to_owned());
        }
    }

    fn show(&mut self, shown: Shown, now: f64) {
        if self.shown != shown {
            // All of this belongs to the tab before.
            self.composed.clear();
            self.moving = Moving::No;
            self.shown = shown;
        }
        let Some(layout) = self.tab().map(|tab| tab.layout.clone()) else {
            self.terminals.clear();
            return;
        };
        let places = place(&layout, Rect::default());
        let machine = self.shown.machine();
        // The other one can have a pane with the same number.
        self.terminals
            .retain(|t| t.id.machine == machine && has(&layout, t.id.id));
        for (pane, _) in &places.panes {
            if !matches!(pane.content, Content::Terminal(_))
                || self.terminals.iter().any(|t| t.id == machine.on(pane.id))
            {
                continue;
            }
            // Without memory for it, the pane stays empty.
            if let Ok((half, reader)) = Pane::new(self.theme.terminal()) {
                let link = &self.machines[machine.0].link;
                if !link.want(Want::Show(pane.id, Box::new(reader))) {
                    half.shown().contact = Contact::Over("Not connected.".to_owned());
                }
                self.terminals
                    .push(Terminal::new(machine.on(pane.id), half, now));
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
            self.keep_zoom();
            is_new = true;
        }
        if let Moving::Sent(_, answer) = &mut self.moving
            && answer.is_in()
        {
            self.moving = Moving::No;
            self.resize();
            is_new = true;
        }
        is_new
    }

    /// The pane that gets the keys.
    fn focus(&self) -> Option<On<PaneId>> {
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
        // It belongs to the pane before.
        self.composed.clear();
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

    /// Makes room for the new pane, if it will be in the shown tab.
    fn room(&self, places: &mut Places) -> Option<Room> {
        if let New::Starts { had, .. } = &self.new
            && let Some((_, at)) = places
                .panes
                .iter()
                .find(|(pane, _)| !had.contains(&pane.id))
        {
            return Some(Room {
                at: *at,
                line: None,
            });
        }
        match self.new.at()? {
            Place::Beside(_, pane, side) => places.make_room(pane.id, side),
            Place::Tab(_) => None,
        }
    }

    /// Of the shown tab.
    fn zoom(&self) -> Zoom {
        // It has to show beside its pane. The zoom is back when it goes.
        if matches!(self.new.at(), Some(Place::Beside(..))) {
            return Zoom::Off;
        }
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

    /// Without the sidebar and the footer, and the pixels of a point.
    fn area(&self) -> Option<(Rect, f32)> {
        let (size, scale) = self.size?;
        Some((beside(size, self.has_sidebar), scale))
    }

    /// Whether what has the focus takes text, so that a plain Space is not the leader. A program in a
    /// terminal always does. Without a server, nobody knows.
    fn takes_text(&self, now: f64) -> bool {
        // What the keys wait for is a terminal.
        if matches!(self.hears, Hears::Panel(_)) || self.order.waits() {
            return true;
        }
        if let New::Asks(ask) = &self.new {
            return ask.takes_text(now);
        }
        let Some(tab) = self.tab() else {
            return self.server().now().is_none();
        };
        let panes = place(&tab.layout, Rect::default()).panes;
        let focus = (panes.iter()).find(|(pane, _)| Some(self.on(pane)) == self.focus());
        focus.is_none_or(|(pane, _)| !matches!(pane.content, Content::Empty))
    }

    /// Opens the panel.
    pub fn find(&mut self, lists: Lists) {
        if works(&self.machines).next().is_some() {
            // It belongs to the pane below.
            self.composed.clear();
            let panel = Panel::new(&self.machines, lists, &self.shortcuts.keys);
            self.hears = Hears::Panel(Box::new(panel));
        }
    }

    pub fn panel(&mut self) -> Option<&mut Panel> {
        match &mut self.hears {
            Hears::Panel(panel) => Some(panel),
            Hears::Leader(_) => None,
        }
    }

    /// The key that closes it can still be held, and its repeats are not for the program.
    pub fn close_panel(&mut self) {
        self.hears = Hears::Leader(Leader::Ended);
    }

    /// A person chose this in the panel.
    pub fn pick(&mut self, choice: Choice, tx: &mut Tx) {
        self.close_panel();
        self.does(Did::Chose(choice), tx);
    }

    fn bring_back(&mut self, pane: On<PaneId>, tx: &mut Tx) {
        self.leave();
        let answer = self.call("pane.show", pane.machine, self.focus(), about(pane.id));
        self.wait(To::Back(pane.id), pane.machine, answer, tx);
    }

    /// By the leader or by the cross.
    fn close(&mut self, pane: On<PaneId>, tx: &mut Tx) {
        // One that starts goes with the answer.
        if let New::Asks(_) = self.new {
            self.leave();
        }
        let answer = self.call("pane.close", pane.machine, Some(pane), about(pane.id));
        if self.focus() == Some(pane) {
            self.wait(To::Next, pane.machine, answer, tx);
        }
    }

    /// Until the answer is in, the keys wait.
    fn wait(&mut self, to: To, machine: At, answer: Option<Answer>, tx: &mut Tx) {
        if let Some(answer) = answer {
            let now = tx.clock();
            self.order.wait(to, machine, answer, now);
            if let (_, Some(next)) = self.order.look(now) {
                tx.wake_at_key(ORDER, next);
            }
        }
    }

    fn act(&mut self, action: Action, tx: &mut Tx) {
        let focus = self.focus();
        match action {
            Action::Split(direction) => {
                // A tab that is not there yet has nothing to split.
                if let (Some(tab), Some(pane)) = (self.at(), focus)
                    && !matches!(self.new.at(), Some(Place::Tab(_)))
                {
                    self.ask(Place::Beside(tab, pane, direction));
                }
            }
            Action::Focus(side) => {
                let (Some(pane), Some(layout), Some((area, _))) =
                    (focus, self.layout(), self.area())
                else {
                    return;
                };
                let mut places = place(&layout, area);
                let from = match (self.new.at(), self.room(&mut places)) {
                    (Some(_), room) => room.map(|room| room.at),
                    (None, _) => {
                        let mut panes = places.panes.iter();
                        panes.find(|(at, _)| at.id == pane.id).map(|(_, at)| *at)
                    }
                };
                let next = from.and_then(|from| layout::neighbour(&places.panes, &from, side));
                if let Some(next) = next {
                    self.leave();
                    self.choose(pane.machine.on(next));
                }
            }
            Action::Close if self.new.at().is_some() => self.leave(),
            Action::Close => {
                if let Some(pane) = focus {
                    self.close(pane, tx);
                }
            }
            Action::NewTab => {
                // Without a tab, there is no other project to mean.
                let Some(project) = self.project().map(|(project, _)| project) else {
                    return;
                };
                self.ask(Place::Tab(project.machine.on(project.id.id)));
            }
            Action::NextTab => self.step(1, tx),
            Action::PreviousTab => self.step(-1, tx),
            Action::Find => self.find(Lists::Everything),
            Action::Hidden => {
                if let Some((project, _)) = self.project() {
                    self.find(Lists::Hidden(project.machine.on(project.id.id)));
                }
            }
            Action::NextWaiting => match sidebar::next_waiting(&self.machines, focus) {
                Some(Waiting::Shown(tab, pane)) => self.go(tab, Some(pane), tx),
                Some(Waiting::Hidden(pane)) => self.bring_back(pane, tx),
                None => {}
            },
            // The place of a new pane cannot be zoomed.
            Action::Zoom if self.new.at().is_some() => {}
            Action::Zoom => self.set_zoom(self.zoom().turn(focus, self.count())),
            Action::Sidebar => {
                self.has_sidebar = !self.has_sidebar;
                self.resize();
            }
            Action::Fold => {
                if let Some((project, _)) = self.project() {
                    let project = project.machine.on(project.id.id);
                    self.folded.turn(project);
                }
            }
        }
    }

    /// The project of the shown tab, and the place of the tab in it. Without a tab, the first project of the
    /// machine that shows.
    fn project(&self) -> Option<(On<&Project>, usize)> {
        let machine = self.shown.machine();
        let shown = self.tab().map(|tab| tab.id);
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

    /// Goes to a tab of the same project. After the last one comes the first.
    fn step(&mut self, by: isize, tx: &mut Tx) {
        let next = self.project().and_then(|(project, at)| {
            let count = project.id.tabs.len() as isize;
            let next = (at as isize + by).checked_rem_euclid(count)?;
            let tab = project.id.tabs.get(next as usize)?;
            Some(project.machine.on(tab.id))
        });
        if let Some(tab) = next {
            self.go(tab, None, tx);
        }
    }

    /// Goes to a tab and gives the keys to this pane of it, if they are still there.
    fn go(&mut self, tab: On<TabId>, pane: Option<On<PaneId>>, tx: &mut Tx) {
        self.leave();
        let work = self.machines[tab.machine.0].server.last();
        if work.is_some_and(|work| tabs(work).any(|there| there.id == tab.id)) {
            let before = self.shown;
            self.show(Shown::Tab(tab), tx.clock());
            self.keep_zoom();
            self.reveal(before, tx);
        }
        let is_there = |pane: &On<PaneId>| {
            let layout = self.tab().map(|tab| &tab.layout);
            pane.machine == self.shown.machine() && layout.is_some_and(|l| has(l, pane.id))
        };
        if let Some(pane) = pane.filter(is_there) {
            self.choose(pane);
        }
    }

    /// Scrolls the sidebar to the shown tab, when it is another one than before.
    fn reveal(&self, before: Shown, tx: &mut Tx) {
        if let Shown::Tab(tab) = self.shown
            && self.shown != before
        {
            tx.scroll_into_view(sidebar::tab_key(tab));
        }
    }

    /// Each terminal gets the size of its place.
    fn resize(&mut self) {
        let Some((area, scale)) = self.area() else {
            return;
        };
        let cell = cell(&self.theme);
        let sizes = self.layout().map_or(Vec::new(), |layout| {
            let mut places = place(&layout, area);
            self.room(&mut places);
            let panes = places.panes.into_iter();
            // Those behind a zoomed one keep their size, so nothing in them moves.
            let sizes = panes.map(|(pane, at)| {
                let is_zoomed = self.zoom() == Zoom::On(self.on(pane));
                let at = if is_zoomed { area } else { at };
                (self.on(pane), layout::size(at, cell, scale))
            });
            sizes.collect()
        });
        for (pane, size) in sizes {
            if let Some(terminal) = self.terminals.iter_mut().find(|t| t.id == pane) {
                terminal.fit(size);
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

    fn focused(&mut self) -> Option<&mut Terminal> {
        let focus = self.focus()?;
        self.terminals.iter_mut().find(|t| t.id == focus)
    }

    /// Sends what somebody typed.
    fn send(&mut self, input: Encode, tx: &mut Tx) {
        if let Some(terminal) = self.focused() {
            terminal.send(input);
            tx.hold_frame(ANSWER);
            self.typed_at = tx.clock();
        }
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

    /// `machine`: whose server does it. `pane`: it says what went wrong. `None`: there is no connection any
    /// more.
    fn call(
        &self,
        command: &'static str,
        machine: At,
        pane: Option<On<PaneId>>,
        args: Map<String, Value>,
    ) -> Option<Answer> {
        let terminal = self.terminals.iter().find(|t| Some(t.id) == pane);
        let failed: Box<dyn FnOnce(String) + Send> = match terminal {
            Some(terminal) => Box::new(terminal.trouble()),
            None => Box::new(|_| {}),
        };
        let (done, answer) = oneshot::channel();
        let sent = self.machines[machine.0].link.want(Want::Call {
            command,
            args,
            failed,
            done,
        });
        sent.then_some(Answer(answer))
    }

    /// The title bar, and the terminal under it. `width`: of the pane. `buttons`: what those of the window
    /// take of it, at the left and the right end of the bar.
    fn pane(&self, pane: &kea_client::Pane, width: f32, buttons: (f32, f32), shows: &Shows) -> El {
        let (theme, id) = (&self.theme, self.on(pane));
        let is_active = Some(id) == self.focus() && self.new.at().is_none();
        let agent = self.agent(Some(id));
        let title = agent::title(&pane.content, agent);
        let close = cross(format!("Close {title}"), is_active, theme);
        let close = close.on_press(move |s: &mut Window, tx: &mut Tx| {
            s.hears = Hears::Leader(Leader::Off);
            s.close(id, tx);
        });
        let status = agent.map(|agent| agent.status);
        let sign = Sign::of(agent).view(status, is_active, theme);
        let sign = match status {
            Some(status) => sign.role("img").label(agent::word(status)),
            None => sign,
        };
        let (font, color) = match is_active {
            true => (theme.strong, theme.ink),
            false => (theme.font, theme.quiet),
        };
        let zoomed = (self.zoom() == Zoom::On(id)).then(|| {
            let says = format!("zoomed, {} more", self.count() - 1);
            (advance(&says, theme.font), says)
        });
        let left = title_left(buttons);
        let name = match status {
            Some(ProgramStatus::Working) => {
                // Between the sign and what is right of the name.
                let zoomed = zoomed.as_ref().map_or(0.0, |(width, _)| ZOOMED + width);
                let room = width - (left + 20.0 + 8.0) - zoomed - (24.0 + 8.0 + buttons.1);
                shows.shimmer.over(&title, font, theme.ink, room)
            }
            _ => text(title).font(font).color(rgb(color)).truncate(),
        };
        let bar = bar(buttons, theme)
            .child(sign)
            .child(name.ml(8.0))
            .children(zoomed.map(|(_, says)| {
                let says = text(says).font(theme.font).color(rgb(theme.quiet));
                says.ml(ZOOMED)
            }))
            .child(spacer())
            .child(close);
        let terminal = self.terminals.iter().find(|terminal| terminal.id == id);
        let body = terminal.map(|terminal| {
            let shows = Shows {
                has_keys: is_active && shows.has_keys,
                composed: if is_active { shows.composed } else { "" },
                ..*shows
            };
            let row = shows.cell.1;
            el().w_full()
                .grow(1.0)
                .min_h(0.0)
                .clip_x()
                .clip_y()
                .fill(rgb(terminal.background()))
                .on_wheel(move |s: &mut Window, event: WheelEvent, tx| s.wheel(id, row, event, tx))
                .child(
                    terminal
                        .view(&shows)
                        .opacity(if is_active { 1.0 } else { 0.8 }),
                )
        });
        let waits = self.order.says().filter(|_| is_active).map(Cow::from);
        let notice = waits.or_else(|| terminal.and_then(Terminal::notice));
        let notice = notice.map(|notice| {
            row()
                .w_full()
                .px(14.0)
                .py(9.0)
                .fill(rgb(theme.surface))
                .border_sides([layout::LINE, 0.0, 0.0, 0.0], rgb(theme.line))
                .child(
                    text(notice.into_owned())
                        .font(theme.font)
                        .color(rgb(theme.ink))
                        .truncate(),
                )
        });
        col()
            .w_full()
            .h_full()
            .clip_x()
            .clip_y()
            .hover_group()
            .press_on_down()
            .on_press(move |s: &mut Window, tx: &mut Tx| {
                if let Some(tab) = s.at() {
                    s.click(tab, Some(id), tx);
                }
            })
            .child(bar)
            .children(body)
            .children(notice)
    }

    fn wheel(&mut self, pane: On<PaneId>, row: f32, event: WheelEvent, tx: &mut Tx) -> bool {
        let rows = match event.ticks {
            Some(notches) if !event.precise => notches * NOTCH,
            _ => event.dy / row,
        };
        let terminal = self.terminals.iter_mut().find(|t| t.id == pane);
        if !terminal.is_some_and(|terminal| terminal.scroll(rows)) {
            tx.live_only();
        }
        true
    }

    /// How the active pane is connected. `None`: the window has no pane yet.
    #[cfg(feature = "timing")]
    pub fn contact(&self) -> Option<crate::pane::Contact> {
        let focus = self.focus()?;
        let terminal = self.terminals.iter().find(|t| t.id == focus)?;
        Some(terminal.contact().clone())
    }

    /// What the first cell of the active pane shows.
    #[cfg(feature = "timing")]
    pub fn first(&self) -> Option<String> {
        let focus = self.focus()?;
        self.terminals.iter().find(|t| t.id == focus)?.first()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::layout::tests::{nested, pane, split};
    use crate::link::{End as Gone, Link};
    use crate::pane::Reader;
    use crate::shortcuts::{Keys, START};
    use kea_client::{Axis, Cause, HiddenPane, ProjectId, Reason, Refused};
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
            worker: None,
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

    /// Without a screen and without a server. The panes have 1000 by 660 points.
    struct Fake {
        window: rune::Runtime<Window>,
        server: watch::Sender<Server>,
        wants: mpsc::UnboundedReceiver<Want>,
        /// The same for the second machine.
        other: watch::Sender<Server>,
        other_wants: mpsc::UnboundedReceiver<Want>,
        readers: Vec<(u64, Reader)>,
        /// Of the commands that the server did not answer.
        waits: Vec<oneshot::Sender<Result<Map<String, Value>, Refused>>>,
        now: f64,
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
            let machines = [("mac", link), ("pc", second)];
            let machines = machines.map(|(name, link)| Machine::new(name.to_owned(), link));
            let machines = machines.into_iter().take(count).collect();
            let window = Window::new(
                machines,
                Shown::First,
                Shortcuts::new(Keys::read(START).map_err(|wrong| wrong.why)),
                std::sync::mpsc::channel().1,
            );
            let env = rune::Env::new(true, 1.0);
            Fake {
                window: rune::Runtime::new(
                    window,
                    view,
                    (SIDE + 1000.0, 660.0 + footer::HEIGHT),
                    env,
                ),
                server,
                wants,
                other,
                other_wants,
                readers: Vec::new(),
                waits: Vec::new(),
                now: 0.0,
            }
        }

        fn has(&mut self, projects: Vec<Project>) {
            let statuses = Vec::new();
            let work = Work { projects, statuses };
            self.server.send_replace(Server::Known(Arc::new(work)));
            self.frame();
        }

        fn shows(&mut self, focus: u64, layout: Layout) {
            let mut tab = tab(100, &[focus]);
            tab.layout = with_programs(layout);
            self.has(vec![project(1000, "shop", vec![tab])]);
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
            });
            self.window.frame(1.0 / 60.0);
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
                    Want::Call {
                        command,
                        args,
                        done,
                        ..
                    } => {
                        self.waits.push(done);
                        called.push((command, args.into()));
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
            let mods = rune::Mods::NONE;
            let input = rune::PhysicalInput::Key {
                key: rune::PhysicalKeyCode::KeyY,
                mods,
                pressed: true,
                repeat: true,
                text: None,
                consumed_mods: mods,
            };
            let key = rune::Key::Text(key.to_owned());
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
        // The rows: the machine until 38, `shop` from 44, its tabs from 72 and 102, `bar` from 146, and
        // its tab from 174.
        let press = |fake: &mut Fake, y| fake.mouse((-100.0, y), (-100.0, y));
        for (y, shown, pane) in [(117.0, 11, 2), (189.0, 20, 4), (87.0, 10, 1)] {
            fake.readers.clear();
            press(&mut fake, y);
            assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(shown))));
            fake.types("b");
            assert_eq!(fake.typed_into(), [pane]);
        }
        // Folded, `bar` is where the first tab was, and the window still shows the same tab.
        press(&mut fake, 58.0);
        press(&mut fake, 97.0);
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(10))));
        assert_eq!(fake.called(), []);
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
        assert!(fake.window.state.says().unwrap().contains("project new"));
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
        let (w, h) = cell(&fake.window.state.theme);
        let fits = |width: f32, height: f32| {
            let (cols, rows) = ((width - 28.0) / w, (height - 60.0) / h);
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
        fake.presses("^qc^^");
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
        fake.mouse((100.0, 600.0), (100.0, 600.0));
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
        fake.presses("^st");
        let below = json!({ "pane": 1, "direction": "down" });
        assert_eq!(fake.called(), [("pane.split", below)]);
        fake.shows(1, with(5));
        fake.did(json!({ "pane": 5 }));
        assert_eq!(fake.called(), [("pane.focus", json!({ "pane": 5 }))]);
        fake.presses("a");
        assert_eq!(fake.typed_into(), [5]);
        fake.shows(5, with(5));
        fake.refuses();
        // Whoever clicks elsewhere before it is there, and typed nothing, stays there.
        fake.presses("^st");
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
        fake.presses("^ct");
        assert_eq!(fake.called(), [("tab.new", json!({ "project": 2 }))]);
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
            (
                "^vt",
                "pane.split",
                shop(&[3], &[]),
                json!({ "pane": 3 }),
                3,
            ),
            (
                "^ct",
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
    fn a_click_comes_after_the_keys_that_were_typed_before_it() {
        let mut fake = fake_shop();
        fake.presses("^vta");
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
            let terminal = fake.window.state.focused().unwrap();
            terminal.says().map(str::to_owned)
        };
        // The server refuses.
        let mut fake = fake_shop();
        fake.presses("^vta");
        fake.refuses();
        assert_eq!(typed(&mut fake), ["", ""]);
        // What the server said of it stays: this does not write over it.
        assert_ne!(trouble(&mut fake).as_deref(), Some(INPUT_DROPPED));
        // The new pane is gone again before the answer.
        fake.presses("^vtb");
        fake.called();
        fake.did(json!({ "pane": 77 }));
        assert_eq!(typed(&mut fake), ["", ""]);
        assert_eq!(trouble(&mut fake).as_deref(), Some(INPUT_DROPPED));
        // No answer: the window says that it waits, and then drops them.
        fake.presses("^vtc");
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
        fake.presses("^vte");
        fake.loses();
        assert_eq!(typed(&mut fake), ["", ""]);
        assert_eq!(trouble(&mut fake).as_deref(), Some(INPUT_DROPPED));
        // What has no room is not kept, and nothing after it.
        fake.presses("^vt");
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
            let panel = fake.window.state.panel().map(|panel| panel.chosen());
            panel.flatten()
        };
        fake.has(projects(vec![tab(10, &[1]), tab(11, &[2])], &[3, 4]));
        fake.frame();
        // The row below the two tabs.
        fake.mouse((-100.0, 147.0), (-100.0, 147.0));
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
        fake.presses(" x");
        assert_eq!(fake.called(), [("pane.close", json!({ "pane": 1 }))]);
        fake.refuses();
        // No tab: a new one is what one can want.
        fake.has(vec![project(1000, "shop", vec![])]);
        fake.presses(" ct");
        assert_eq!(fake.called(), [("tab.new", json!({ "project": 1000 }))]);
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
                statuses: Vec::new(),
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
            });
        }

        /// What the window wants from the second machine: the panes that it shows, and the commands.
        fn other_called(&mut self) -> (Vec<Reader>, Vec<&'static str>) {
            let (mut readers, mut called) = (Vec::new(), Vec::new());
            while let Ok(want) = self.other_wants.try_recv() {
                match want {
                    Want::Show(_, reader) => readers.push(*reader),
                    Want::Call { command, done, .. } => {
                        self.waits.push(done);
                        called.push(command);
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
        for (keys, command) in [("^l", "pane.focus"), ("^z", ""), ("^vt", "pane.split")] {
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
        assert_eq!(fake.window.state.terminals.len(), 2);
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
    fn the_window_begins_with_the_first_machine_that_has_a_tab() {
        let mut fake = Fake::with(2);
        let projects = vec![project(1, "bar", vec![tab(10, &[1])])];
        let work = Arc::new(Work {
            projects,
            statuses: Vec::new(),
        });
        // Not before it is known what is here.
        fake.other_is(Server::Known(work));
        assert_eq!(fake.window.state.shown, Shown::First);
        fake.server.send_replace(Server::Over {
            end: Gone::NoServer,
            why: "no Kea server runs".to_owned(),
            work: None,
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
        Server::Known(Arc::new(Work { projects, statuses }))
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

    #[test]
    fn a_paste_whose_clipboard_is_late_goes_to_no_other_pane() {
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        fake.window.update(|s, tx| {
            let mods = match cfg!(target_os = "macos") {
                true => rune::Mods::LOGO | rune::Mods::CMD,
                false => rune::Mods::CTRL | rune::Mods::SHIFT,
            };
            let key = rune::Key::Command('v');
            assert!(on_key(s, &KeyEvent { key, mods }, tx));
        });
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
    fn this_machine_does_not_wait_for_an_action_on_another_one() {
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        fake.presses("^vta");
        fake.other_called();
        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(10)), None, tx));
        fake.presses("local");
        fake.frame();
        assert_eq!(fake.window.state.shown, Shown::Tab(HERE.on(TabId(10))));
        assert_eq!(typed_here(&mut fake), "local");
    }

    /// The list of the starting file: `c`, `p`, and `t`.
    fn asks(fake: &Fake) -> Option<Place> {
        match &fake.window.state.new {
            New::Asks(ask) => Some(ask.at),
            New::No | New::Starts { .. } => None,
        }
    }

    #[test]
    fn a_new_pane_or_tab_starts_nothing_before_a_letter_of_the_list() {
        for keys in ["^v", "^c"] {
            let mut fake = fake_shop();
            fake.presses(keys);
            let enter = |fake: &mut Fake| {
                let (key, mods) = (rune::Key::Enter, rune::Mods::NONE);
                fake.window.update(|s, tx| {
                    on_key(s, &KeyEvent { key, mods }, tx);
                });
            };
            enter(&mut fake);
            // No letter of the list. Then the `c` and the `t` in the same text are none either.
            fake.presses("echo t");
            enter(&mut fake);
            fake.window
                .update(|s, tx| s.does(Did::Paste("t".to_owned()), tx));
            fake.frame();
            assert_eq!(fake.called(), [], "{keys}");
            assert!(asks(&fake).is_some());
            // One takes the text back, and chooses.
            for _ in 0.."echo tt".len() {
                fake.window
                    .update(|s, tx| s.does(Did::Key(kea_term::Key::BACKSPACE), tx));
            }
            fake.presses("C");
            let called = fake.called();
            assert_eq!(called.len(), 1);
            assert_eq!(called[0].1["program"], json!(["claude"]));
            assert!(fake.typed_into().is_empty());
        }
    }

    #[test]
    fn what_leads_elsewhere_closes_the_place_of_a_new_pane_and_starts_nothing() {
        let esc = |fake: &mut Fake| {
            fake.window
                .update(|s, tx| s.does(Did::Key(kea_term::Key::ESCAPE), tx));
        };
        // The pane 1 has 100 points, and the place the right half of them.
        let old = |fake: &mut Fake| fake.mouse((20.0, 300.0), (20.0, 300.0));
        type End<'a> = &'a dyn Fn(&mut Fake);
        let ends: [(&str, End, u64); 6] = [
            ("esc", &esc, 1),
            ("click", &old, 1),
            ("left", &|fake| fake.presses("^h"), 1),
            // The place is between 1 and 2.
            ("right", &|fake| fake.presses("^l"), 2),
            ("close", &|fake| fake.presses("^x"), 1),
            ("next tab", &|fake| fake.presses("^n"), 111),
        ];
        for (name, end, pane) in ends {
            let mut fake = fake_shop();
            fake.has(shop(&[], &[11]));
            fake.presses("^v");
            fake.frame();
            assert!(asks(&fake).is_some());
            end(&mut fake);
            assert!(asks(&fake).is_none(), "{name}");
            let called = fake.called();
            assert!(called.iter().all(|(c, _)| *c == "pane.focus"), "{name}");
            fake.presses("t");
            assert_eq!(fake.typed_into(), [pane], "{name}");
        }
        // Its pane goes, or its tab.
        for now in [vec![tab(10, &[2])], vec![tab(11, &[5])]] {
            let mut fake = fake_shop();
            fake.presses("^v");
            fake.has(vec![project(1, "shop", now)]);
            assert!(asks(&fake).is_none());
        }
        // A tab beside it changes nothing, and nothing of the window does.
        let mut fake = fake_shop();
        fake.presses("^v^z^b^o^o^b");
        fake.has(shop(&[], &[11]));
        assert!(asks(&fake).is_some());
        // The next one takes its place.
        fake.presses("^s");
        let (tab, pane) = (HERE.on(TabId(10)), HERE.on(PaneId(1)));
        let below = Place::Beside(tab, pane, Direction::Down);
        assert_eq!(asks(&fake), Some(below));
        fake.presses("^c^v^h");
        assert_eq!(asks(&fake), Some(Place::Tab(HERE.on(ProjectId(1)))));
        assert_eq!(fake.called(), []);
    }

    #[test]
    fn a_program_that_cannot_start_keeps_the_place_and_nothing_gets_its_keys() {
        let mut fake = fake_shop();
        fake.presses("^vpec");
        assert_eq!(fake.called().len(), 1);
        // The server shows the new pane for a moment, and takes it away again.
        fake.has(shop(&[3], &[]));
        fake.has(shop(&[], &[]));
        fake.refuses();
        assert!(asks(&fake).is_some());
        // The rest of the line, with letters of the list.
        fake.presses("ho pct");
        assert_eq!(fake.called(), []);
        for _ in 0.."echo pct".len() {
            fake.window
                .update(|s, tx| s.does(Did::Key(kea_term::Key::BACKSPACE), tx));
        }
        fake.waits_for(1.0);
        fake.presses("t");
        assert_eq!(fake.called().len(), 1);
        // It says no before one typed anything more.
        fake.refuses();
        fake.presses("c");
        assert_eq!(fake.called(), []);
        fake.window
            .update(|s, tx| s.does(Did::Key(kea_term::Key::BACKSPACE), tx));
        fake.waits_for(1.0);
        fake.presses("c");
        assert_eq!(fake.called().len(), 1);
        assert!(fake.typed_into().is_empty());
    }

    #[test]
    fn a_click_on_a_line_of_the_list_starts_it_beside_its_pane() {
        let mut fake = fake_shop();
        let sizes = |fake: &mut Fake| {
            let heard = fake.heard().into_iter();
            heard.map(|(_, size, _)| size).collect::<Vec<_>>()
        };
        let before = sizes(&mut fake);
        fake.presses("^v");
        fake.frame();
        // The pane gives half of its 100 points, and the other one nothing.
        let now = sizes(&mut fake);
        assert!(now[0].0 < before[0].0 && now[1] == before[1]);
        // Beside the list, and then on its third line.
        fake.mouse((75.0, 500.0), (75.0, 500.0));
        assert!(asks(&fake).is_some());
        fake.mouse((75.0, 435.0), (75.0, 435.0));
        let right = json!({ "pane": 1, "direction": "right" });
        assert_eq!(fake.called(), [("pane.split", right)]);
        fake.presses("a");
        fake.has(shop(&[3], &[]));
        // The new pane is there before the answer, and the place is only over it.
        let room = |fake: &Fake| {
            let layout = fake.window.state.layout().unwrap().into_owned();
            let mut places = place(&layout, fake.window.state.area().unwrap().0);
            let room = fake.window.state.room(&mut places).unwrap().at;
            (room, places.panes[2].1)
        };
        let (over, new) = room(&fake);
        assert_eq!(over, new);
        fake.did(json!({ "pane": 3 }));
        assert!(fake.window.state.new.at().is_none());
        assert_eq!(fake.typed_into(), [3]);
    }

    #[test]
    fn a_new_pane_of_another_machine_starts_there_and_its_keys_stay_there() {
        let mut fake = on_pc(vec![project(1, "bar", vec![tab(10, &[1])])]);
        for keys in ["^vtrm", "^ctrm"] {
            fake.presses(keys);
            assert_eq!(fake.other_called().1.len(), 1);
            fake.refuses();
            assert_eq!(asks(&fake).unwrap().machine(), At(1));
            fake.presses("t");
            assert!(fake.other_called().1.is_empty());
            // Away: nothing can start, and the place says so.
            fake.window
                .update(|s, tx| s.does(Did::Key(kea_term::Key::ESCAPE), tx));
        }
        fake.presses("^v");
        fake.other_away();
        fake.presses("t");
        assert!(asks(&fake).is_some());
        fake.window
            .update(|s, tx| s.click(HERE.on(TabId(10)), None, tx));
        assert!(asks(&fake).is_none());
        assert_eq!(fake.called(), []);
        assert_eq!(typed_here(&mut fake), "");
    }
}
