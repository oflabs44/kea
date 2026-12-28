//! The buttons of the window: icons in the foot of the sidebar, or at the top right when the sidebar is hidden. The name of
//! one shows while the mouse or the keyboard is on it.

use rune::text::advance;
use rune::{Cursor, El, Icon, Tx, el, icon, row, text};

use crate::agent::DOT;
use crate::command::Action;
use crate::draw::rgb;
use crate::ground;
use crate::layout::{self, LINE, round};
use crate::order::Did;
use crate::panel::Choice;
use crate::theme::Theme;
use crate::window::Window;
use crate::{page, tasks};

/// As wide as high.
pub const SIZE: f32 = 32.0;
const BETWEEN: f32 = 4.0;
/// The height of a name, and how far it is from the button and from the edges of its part of the window.
const NAME: f32 = 28.0;
const FREE: f32 = 8.0;

static SIDEBAR: Icon = Icon::svg(
    "sidebar",
    r#"<svg viewBox="0 0 16 16"><rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2" fill="none" stroke="currentColor" stroke-width="1.5"/><path fill="none" stroke="currentColor" stroke-width="1.5" d="M6 3v10"/></svg>"#,
);
static LENS: Icon = Icon::svg(
    "lens",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M11.5 7a4.5 4.5 0 1 1-9 0 4.5 4.5 0 0 1 9 0M10.3 10.3 14 14"/></svg>"#,
);
static BELL: Icon = Icon::svg(
    "bell",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M4 11.5V7a4 4 0 0 1 8 0v4.5M2 11.5h12M6.5 14h3"/></svg>"#,
);
static MORE: Icon = Icon::svg(
    "more",
    r#"<svg viewBox="0 0 16 16"><path fill="currentColor" d="M4.75 8a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 0 1 2.5 0m4.5 0a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 0 1 2.5 0m4.5 0a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 0 1 2.5 0"/></svg>"#,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Which {
    Find,
    Notices,
    Tasks,
    Settings,
}

impl Which {
    pub const ALL: [Which; 4] = [Self::Find, Self::Notices, Self::Tasks, Self::Settings];

    pub fn action(self) -> Action {
        match self {
            Self::Find => Action::Find,
            Self::Notices => Action::Notices,
            Self::Tasks => Action::Tasks,
            Self::Settings => Action::Settings,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Find => "Find",
            Self::Notices => "Notifications",
            Self::Tasks => tasks::NAME,
            Self::Settings => page::NAME,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Find => "find",
            Self::Notices => "bell",
            Self::Tasks => "page-Tasks",
            Self::Settings => "page-Settings",
        }
    }

    fn sign(self) -> &'static Icon {
        match self {
            Self::Find => &LENS,
            Self::Notices => &BELL,
            Self::Tasks => &tasks::SIGN,
            Self::Settings => &page::SIGN,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Hash)]
pub struct Tool {
    pub which: Which,
    /// Its shortcut, or nothing.
    pub keys: String,
    /// What waits there for the person, in words. The button has a dot then.
    pub waits: Option<String>,
    /// Its page shows.
    pub is_shown: bool,
}

/// On which side of the buttons their names show.
#[derive(Clone, Copy, PartialEq)]
pub enum Names {
    Above,
    Below,
}

/// How wide so many of them are.
pub fn width(count: usize) -> f32 {
    (count as f32 * (SIZE + BETWEEN) - BETWEEN).max(0.0)
}

/// How many of them have room in this width. One always shows.
pub fn fitting(room: f32) -> usize {
    ((room + BETWEEN) / (SIZE + BETWEEN)).max(1.0) as usize
}

/// They stand from `left` on in a part of the window that is so `wide`, and no name goes over its edges.
pub fn view(all: &[Tool], left: f32, wide: f32, names: Names, theme: &Theme) -> El {
    let each = all.iter().enumerate().map(|(nth, one)| {
        let which = one.which;
        let x = left + nth as f32 * (SIZE + BETWEEN);
        let says = match &one.keys[..] {
            "" => which.name().to_owned(),
            keys => format!("{}  {keys}", which.name()),
        };
        let width = advance(&says, theme.font).ceil() + 20.0;
        let last = (wide - width - FREE).max(FREE);
        let at = (x + (SIZE - width) / 2.0).clamp(FREE, last) - x;
        let y = match names {
            Names::Above => -NAME - 6.0,
            Names::Below => SIZE + 10.0,
        };
        let says = text(says).font(theme.font).color(rgb(theme.ink)).nowrap();
        let name = row()
            .absolute(at, y)
            .size(width, NAME)
            .center()
            .radius(round::PART)
            .fill(rgb(theme.floats))
            .border(LINE, ground::hair(theme))
            .group_opacity(0.0, 1.0)
            .group_focus_within(which.key())
            .child(says);
        let mark = one.waits.as_ref().map(|_| {
            let dot = el().size(DOT, DOT).radius(DOT / 2.0);
            dot.fill(rgb(theme.needs_you)).absolute(20.0, 4.0)
        });
        let label = match &one.waits {
            Some(waits) => format!("{}: {waits}", which.name()),
            None => which.name().to_owned(),
        };
        let button = el()
            .key(which.key())
            .label(label)
            .size(SIZE, SIZE)
            .center()
            .radius(round::PART)
            .focusable(true)
            .focus_ring(2.0, 0.0, rgb(theme.active))
            .hover_group();
        let (button, color) = match one.is_shown {
            true => (button.fill(ground::chosen(theme)), theme.ink),
            false => (
                button.hover_fill(ground::wash(theme, ground::HOVER)),
                theme.quiet,
            ),
        };
        let sign = icon(which.sign(), layout::icon::FULL).color(rgb(color));
        acts(button, which.action())
            .child(sign.group_color(rgb(theme.ink)))
            .children(mark)
            .child(name)
    });
    // A press between two of them is not for the window.
    row().gap(BETWEEN).no_window_drag().children(each)
}

fn acts(button: El, action: Action) -> El {
    button
        .role("button")
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut Window, tx: &mut Tx| {
            // Else it keeps the focus, and the next key that the person presses shows its ring and its name.
            tx.blur();
            s.does(Did::Chose(Choice::Act(action)), tx);
        })
}

/// Shows the sidebar, or hides it.
pub fn toggle(theme: &Theme) -> El {
    let toggle = el()
        .key("sidebar")
        .label("Sidebar")
        .help("Show or hide the sidebar")
        .size(layout::BUTTON, layout::BUTTON)
        .center()
        .radius(round::PART)
        .hover_group()
        .hover_fill(ground::wash(theme, ground::HOVER));
    let sign = icon(&SIDEBAR, layout::icon::FULL).color(rgb(theme.quiet));
    acts(toggle, Action::Sidebar).child(sign.group_color(rgb(theme.ink)))
}

/// The button in the header of a pane for all that one can do with it. It shows under the mouse, or when the pane is the
/// active one.
pub fn more(title: &str, is_active: bool, theme: &Theme) -> El {
    let sign = icon(&MORE, layout::icon::FULL).color(rgb(theme.quiet));
    el().key("more")
        .role("button")
        .label(format!("More for {title}"))
        .cursor(Cursor::Pointer)
        .size(layout::SMALL_BUTTON, layout::SMALL_BUTTON)
        .center()
        .hover_group()
        .radius(round::SMALL)
        .hover_fill(ground::wash(theme, ground::HOVER))
        .group_opacity(if is_active { 1.0 } else { 0.0 }, 1.0)
        .child(sign.group_color(rgb(theme.ink)))
}
