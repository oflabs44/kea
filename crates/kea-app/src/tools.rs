//! The buttons of the window: icons in the foot of the sidebar, or at the top right when the sidebar is hidden. The name of
//! one shows while the mouse or the keyboard is on it.

use std::cmp::Reverse;
use std::f32::consts::{FRAC_PI_2, TAU};

use kea_client::{FooterWord, Level};
use rune::text::advance;
use rune::{
    Cursor, El, Icon, LineCap, Path, Shape, TextStyle, Tx, canvas, col, el, icon, row, spacer, text,
};

use crate::agent::DOT;
use crate::call::Call;
use crate::command::Action;
use crate::draw::rgb;
use crate::ground;
use crate::layout::{self, round};
use crate::order::Did;
use crate::panel::Choice;
use crate::plugin_page::{self, PageId, PluginPage};
use crate::theme::Theme;
use crate::window::Window;
use crate::{page, tasks};

/// As wide as high.
pub const SIZE: f32 = 32.0;
const BETWEEN: f32 = 4.0;
/// The height of a name, and how far it is from the button and from the edges of its part of the window.
const NAME: f32 = 28.0;
const FREE: f32 = 8.0;
/// A ring: how wide it is, and how thick its line.
const RING: f32 = 18.0;
const THICK: f32 = 3.0;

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

#[derive(Debug, Clone, PartialEq, Hash)]
pub enum Which {
    Find,
    Notices,
    Tasks,
    Plugin(PageId, PluginPage),
    Settings,
}

impl Which {
    pub fn calls(&self) -> Call {
        match self {
            Self::Find => Call::Act(Action::Find),
            Self::Notices => Call::Act(Action::Notices),
            Self::Tasks => Call::Act(Action::Tasks),
            Self::Plugin(_, page) => plugin_page::call(page),
            Self::Settings => Call::Act(Action::Settings),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Find => "Find",
            Self::Notices => "Notifications",
            Self::Tasks => tasks::NAME,
            Self::Plugin(_, page) => &page.title,
            Self::Settings => page::NAME,
        }
    }

    fn key(&self) -> String {
        match self {
            Self::Find => "find".to_owned(),
            Self::Notices => "bell".to_owned(),
            Self::Tasks => "page-Tasks".to_owned(),
            Self::Plugin(_, page) => format!("page-of-{}", page.plugin),
            Self::Settings => "page-Settings".to_owned(),
        }
    }

    fn sign(&self) -> &'static Icon {
        match self {
            Self::Find => &LENS,
            Self::Notices => &BELL,
            Self::Tasks => &tasks::SIGN,
            Self::Plugin(_, page) => plugin_page::sign(&page.icon),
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
        let which = &one.which;
        let x = left + nth as f32 * (SIZE + BETWEEN);
        let says = match &one.keys[..] {
            "" => which.name().to_owned(),
            keys => format!("{}  {keys}", which.name()),
        };
        let name = card(&says, theme.font, &which.key(), x, wide, names, theme);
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
            .radius(round::CONTROL)
            .focusable(true)
            .focus_ring(2.0, 0.0, rgb(theme.active))
            .hover_group();
        let (button, color) = match one.is_shown {
            true => (button.fill(ground::chosen(theme)), theme.ink),
            false => (button.hover_fill(ground::hover(theme)), theme.quiet),
        };
        let sign = icon(which.sign(), layout::icon::FULL).color(rgb(color));
        acts(button, which.calls())
            .child(sign.group_color(rgb(theme.ink)))
            .children(mark)
            .child(name)
    });
    // A press between two of them is not for the window.
    row().gap(BETWEEN).no_window_drag().children(each)
}

/// What shows while the mouse or the keyboard is on the part with this key, which begins at `x`. The first line has the
/// font `first`. The others are small and quiet.
fn card(
    says: &str,
    first: TextStyle,
    key: &str,
    x: f32,
    wide: f32,
    names: Names,
    theme: &Theme,
) -> El {
    let quiet = theme.on(&theme.grounds.floats).quiet;
    let lines = says.lines().enumerate().map(|(nth, line)| match nth {
        0 => (line, first, theme.ink),
        _ => (line, theme.font, quiet),
    });
    let lines: Vec<_> = lines.collect();
    let widths = lines.iter().map(|(line, font, _)| advance(line, *font));
    let width = widths.fold(0.0, f32::max).ceil() + 20.0;
    let width = width.min(wide - 2.0 * FREE);
    let below = lines.iter().skip(1).map(|(_, font, _)| font.line_height);
    let height = NAME + below.sum::<f32>();
    let last = (wide - width - FREE).max(FREE);
    let at = (x + (SIZE - width) / 2.0).clamp(FREE, last) - x;
    let y = match names {
        Names::Above => -height - 6.0,
        Names::Below => SIZE + 10.0,
    };
    let lines = lines.into_iter().map(|(line, font, color)| {
        let line = text(line.to_owned()).font(font).color(rgb(color));
        line.max_w(width - 20.0).truncate()
    });
    row()
        .absolute(at, y)
        .size(width, height)
        .center()
        .radius(round::CONTROL)
        .fill(rgb(theme.floats))
        .border(crate::layout::HAIR, ground::hair(theme))
        .group_opacity(0.0, 1.0)
        .group_focus_within(key)
        .child(col().children(lines))
}

/// What plugins say as a ring, at the right end of the foot of the sidebar: behind so many buttons, in a foot that is so
/// `wide` and has so much `room` at both ends. When there is no room for all, those that warn stay.
pub fn rings(all: &[FooterWord], buttons: usize, wide: f32, room: f32, theme: &Theme) -> [El; 2] {
    let free = wide - 2.0 * room - width(buttons) - BETWEEN;
    let mut fit: Vec<_> = all.iter().enumerate().collect();
    fit.sort_by_key(|(_, word)| Reverse(word.level));
    fit.truncate(fitting(free));
    // By their names again, so that none changes its place when another one warns.
    fit.sort_by_key(|(at, _)| *at);
    let left = wide - room - width(fit.len());
    let each = fit.into_iter().enumerate().filter_map(|(nth, (_, word))| {
        let ring = word.ring.as_ref()?;
        let share = f32::from(ring.share) / 10_000.0;
        let color = match word.level {
            Level::Info => theme.info,
            Level::Warning => theme.warning,
            Level::Error => theme.failed,
        };
        let (middle, radius) = ([RING / 2.0; 2], (RING - THICK) / 2.0);
        let arc = |share| Path::arc(middle, radius, -FRAC_PI_2, share * TAU - FRAC_PI_2);
        let shape = Shape::new()
            .stroke_path(&arc(1.0), THICK, LineCap::Butt, rgb(theme.quiet).alpha(0.3))
            .stroke_path(&arc(share), THICK, LineCap::Round, rgb(color));
        let key = format!("ring-{}", word.plugin);
        let x = left + nth as f32 * (SIZE + BETWEEN);
        let says = ring.about.as_ref().unwrap_or(&word.text);
        let name = card(says, theme.medium, &key, x, wide, Names::Above, theme);
        let part = el()
            .key(key)
            .role("meter")
            .label(match &ring.about {
                Some(about) => format!("{}. {}", word.text, about.replace('\n', ". ")),
                None => word.text.clone(),
            })
            .range_value(share.into(), 0.0, 1.0)
            .size(SIZE, SIZE)
            .center()
            .radius(round::CONTROL)
            .focusable(true)
            .focus_ring(2.0, 0.0, rgb(theme.active))
            .hover_group()
            // A click does nothing, so the pane keeps the keys.
            .on_press(|_: &mut Window, tx: &mut Tx| tx.blur());
        Some(part.child(canvas(shape).size(RING, RING)).child(name))
    });
    let rings = row().gap(BETWEEN).no_window_drag().children(each);
    [spacer(), rings]
}

fn acts(button: El, call: Call) -> El {
    button
        .role("button")
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut Window, tx: &mut Tx| {
            // Else it keeps the focus, and the next key that the person presses shows its ring and its name.
            tx.blur();
            s.does(Did::Chose(Choice::of(call.clone())), tx);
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
        .radius(round::CONTROL)
        .hover_group()
        .hover_fill(ground::hover(theme));
    let sign = icon(&SIDEBAR, layout::icon::FULL).color(rgb(theme.quiet));
    acts(toggle, Call::Act(Action::Sidebar)).child(sign.group_color(rgb(theme.ink)))
}

/// The button in the header of a pane for all that one can do with it. It shows under the mouse, or when the pane is the
/// active one.
pub fn more(title: &str, is_active: bool, theme: &Theme) -> El {
    let more = small("more", &MORE, format!("More for {title}"), theme);
    more.group_opacity(if is_active { 1.0 } else { 0.0 }, 1.0)
}

/// The button in the header of a page that finds something in it.
pub fn lens(says: &'static str, theme: &Theme) -> El {
    small("lens", &LENS, says.to_owned(), theme).help(says)
}

fn small(key: &'static str, sign: &'static Icon, label: String, theme: &Theme) -> El {
    let sign = icon(sign, layout::icon::FULL).color(rgb(theme.quiet));
    el().key(key)
        .role("button")
        .label(label)
        .cursor(Cursor::Pointer)
        .size(layout::SMALL_BUTTON, layout::SMALL_BUTTON)
        .center()
        .hover_group()
        .radius(round::PART)
        .hover_fill(ground::hover(theme))
        .child(sign.group_color(rgb(theme.ink)))
}
