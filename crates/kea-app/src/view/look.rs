//! The properties of Rune's elements in a view. This is the one list of them: what is not here, a view cannot do. The
//! names and most of the values are those of `@rune/ui`, so that what somebody knows of Rune is right here too.

use rune::{
    Align, Anim, Color, Cursor, Effect, El, LineCap, Link, LoopSpec, Path, ScrollSpec, Shape, Span,
    Spring, SurfaceFit, Transition, Vec2, canvas_with, col, color::hex, el, row, spacer, text,
};
use serde_json::{Map, Value};

use crate::draw::rgb;
use crate::editor::markdown::is_link;
use crate::layout::{EDGE, ROW, STEP, round};
use crate::links::{self, Base};
use crate::theme::{Theme, row_of};
use crate::view::parts::{Event, Kind, Own, said};
use crate::view::picture::{Picture, Pictures};

/// In points. More than any window, and little enough to count with.
const MOST: f32 = 100_000.0;
/// Of a text. A letter is a picture in the memory.
const MOST_SIZE: f32 = 400.0;
const MOST_SCALE: f32 = 20.0;
const MOST_BLUR: f32 = 100.0;
/// Times its own size.
const MOST_SLIDE: f64 = 100.0;
const MOST_STOPS: usize = 16;

/// What works in Rune, and not in a view.
const OFF: [(&str, &str); 16] = [
    (
        "raise",
        "it would paint over what Kea itself shows. The last one in a <box> is on top",
    ),
    (
        "help",
        "its bubble would be outside of the pane. Show the text in the view, with onHover",
    ),
    (
        "helpOpen",
        "its bubble would be outside of the pane. Show the text in the view, with onHover",
    ),
    ("helpSide", "a view has no 'help'"),
    (
        "menuTrigger",
        "a view opens no menu of the window. Show the choices in the view",
    ),
    (
        "matched",
        "it moves over the whole window. Use 'enter' and 'exit'",
    ),
    (
        "layout",
        "an element is at its new place at once. Use 'enter' and 'exit'",
    ),
    ("matchedCrop", "a view has no 'matched'"),
    ("corners", "all four are alike. Use radius=\"group\""),
    (
        "focusable",
        "Kea has the keys: they go to all that has onPress",
    ),
    ("selected", "use fill=\"selected\""),
    (
        "onScroll",
        "the view would run for each step. Use scrollY, and stickBottom",
    ),
    (
        "className",
        "each look is a property of its own, such as fill and pad",
    ),
    (
        "style",
        "each look is a property of its own, such as fill and pad",
    ),
    ("onClick", "it is onPress"),
    ("dir", "a view goes from left to right"),
];

type Got<T> = Result<T, String>;

pub struct With<'a> {
    pub theme: &'a Theme,
    pub pictures: &'a Pictures,
}

/// Makes the element, with nothing in it. An error is the same with each theme, and with no picture.
pub fn look(own: &Own, with: &With) -> Got<El> {
    let theme = with.theme;
    let mut font = theme.font;
    let mut ink = rgb(theme.ink);
    let mut all = Later::default();
    let mut e = match own.kind {
        Kind::Row => row(),
        Kind::Col => col(),
        Kind::Box => el(),
        Kind::Spacer => spacer(),
        Kind::Text | Kind::Rich => text(content(own)),
        Kind::Shape => shape(own, theme)?,
        Kind::Picture => picture(own, with)?,
    };
    let is_text = own.kind.is_text();
    // One side goes before all of them, in whatever order they are written.
    for (name, value) in own.props.iter() {
        let p = Prop { name, value, theme };
        e = match &name[..] {
            "pad" => p.length().map(|n| e.pt(n).pr(n).pb(n).pl(n))?,
            "m" => p.length().map(|n| e.mt(n).mr(n).mb(n).ml(n))?,
            _ => e,
        };
    }
    for (name, value) in own.props.iter() {
        let p = Prop { name, value, theme };
        e = match &name[..] {
            "px" => p.length().map(|n| e.pl(n).pr(n))?,
            "py" => p.length().map(|n| e.pt(n).pb(n))?,
            "mx" => p.length().map(|n| e.ml(n).mr(n))?,
            "my" => p.length().map(|n| e.mt(n).mb(n))?,
            _ => e,
        };
    }
    for (name, value) in own.props.iter() {
        let p = Prop { name, value, theme };
        e = match &name[..] {
            "pad" | "m" | "px" | "py" | "mx" | "my" => e,
            "pt" => e.pt(p.length()?),
            "pr" => e.pr(p.length()?),
            "pb" => e.pb(p.length()?),
            "pl" => e.pl(p.length()?),
            "mt" => e.mt(p.length()?),
            "mr" => e.mr(p.length()?),
            "mb" => e.mb(p.length()?),
            "ml" => e.ml(p.length()?),
            "gap" => e.gap(p.length()?),
            "w" => match p.size()? {
                Size::Points(n) => e.w(n),
                Size::Part(1.0) => e.w_full(),
                Size::Part(part) => e.w_frac(part),
            },
            "h" => match p.size()? {
                Size::Points(n) => e.h(n),
                Size::Part(1.0) => e.h_full(),
                Size::Part(part) => e.h_frac(part),
            },
            "minW" => e.min_w(p.length()?),
            "maxW" => e.max_w(p.length()?),
            "minH" => e.min_h(p.length()?),
            "maxH" => e.max_h(p.length()?),
            // `<box grow>` is what everybody writes first.
            "grow" if p.value == &Value::Bool(true) => e.grow(1.0),
            "grow" => e.grow(p.within(0.0, MOST)?),
            // As in CSS: 0 is no, 1 is yes.
            "shrink" if p.value == &Value::from(0) => e,
            "shrink" if p.value == &Value::from(1) => e.shrink(),
            "shrink" => p.when(e, El::shrink)?,
            "cols" => e.equal_columns(p.within(1.0, 100.0)? as usize),
            "minCol" => e.auto_fit_columns(p.within(1.0, MOST)?),
            "aspect" => e.aspect_ratio(p.within(0.01, 100.0)?),
            "align" => match p.one_of(&["start", "center", "end", "stretch"])? {
                0 => e.items_start(),
                1 => e.items_center(),
                2 => e.items_end(),
                _ => e.items_stretch(),
            },
            "justify" => match p.one_of(&["start", "center", "end", "between"])? {
                0 => e.justify_start(),
                1 => e.justify_center(),
                2 => e.justify_end(),
                _ => e.justify_between(),
            },
            "center" => p.when(e, El::center)?,
            "pin" => {
                let [l, t, r, b] = p.fields(["left", "top", "right", "bottom"])?;
                e.pin(l, t, r, b)
            }
            "wrap" if !is_text => p.when(e, El::flex_wrap)?,
            "d" | "viewBox" | "fill" | "stroke" | "strokeWidth" if own.kind == Kind::Shape => e,
            "src" | "fit" if own.kind == Kind::Picture => e,
            "fill" => e.fill(p.color()?),
            "hover" => e.hover_fill(p.color()?),
            "press" => e.press_fill(p.color()?),
            "opacity" => e.opacity(p.within(0.0, 1.0)?),
            "border" => later(e, &mut all.border.1, Some(p.color()?)),
            "borderWidth" => later(e, &mut all.border.0, Some(p.within(0.0, MOST)?)),
            "outline" => later(e, &mut all.outline.1, Some(p.color()?)),
            "outlineWidth" => later(e, &mut all.outline.0, Some(p.within(0.0, MOST)?)),
            "shadow" => {
                let (y, blur) = [(1.0, 3.0), (6.0, 16.0), (12.0, 32.0)]
                    [p.one_of(&["raised", "floating", "overlay"])?];
                e.shadow(
                    y,
                    blur,
                    Color::BLACK.alpha(if theme.is_light() { 0.16 } else { 0.5 }),
                )
            }
            "gradient" => later(e, &mut all.stops, p.stops()?),
            "angle" => later(e, &mut all.angle, p.within(-MOST, MOST)?),
            "radius" => {
                // "small" was a size of its own once, and views still say it.
                let sizes = [round::CARD, round::CONTROL, round::PART, round::PART];
                let radius = sizes[p.one_of(&["group", "control", "part", "small"])?];
                later(e, &mut all.radius, radius)
            }
            "clip" => later(e, &mut all.clips, p.flag()?),
            "sticky" => p.when(e, |e| e.sticky_top(0.0))?,
            "scrollY" => later(e, &mut all.scrolls.1, p.flag()?),
            "scrollX" => later(e, &mut all.scrolls.0, p.flag()?),
            "stickBottom" => later(e, &mut all.sticks, p.flag()?),
            "offset" => {
                let [x, y] = p.fields(["x", "y"])?;
                e.offset(x.unwrap_or(0.0), y.unwrap_or(0.0))
            }
            "origin" => {
                let [x, y] = p.fields(["x", "y"])?;
                e.origin(x.unwrap_or(0.5), y.unwrap_or(0.5))
            }
            "scale" => e.scale(p.within(0.0, MOST_SCALE)?),
            "rotate" => e.rotate(p.within(-MOST, MOST)?.to_radians()),
            "pressScale" => e.press_scale(p.within(0.01, MOST_SCALE)?),
            "hoverGroup" => p.when(e, El::hover_group)?,
            "hoverGroupColor" => e.group_color(p.color()?),
            "revealOnHover" => p.when(e, |e| e.group_opacity(0.0, 1.0))?,
            "hoverTransition" => {
                let anim = Anim::from(Spring::new(p.within(0.001, 60.0)?, 0.0));
                e.hover_motion(anim, anim)
            }
            "enter" => later(e, &mut all.enter, Some(presence(&p, false)?)),
            "exit" => later(e, &mut all.exit, Some(presence(&p, true)?)),
            "loop" => e.looping(looping(&p)?),
            "cursor" => e.cursor(cursor(&p)?),
            "label" => e.label(super::safe(p.text()?)),
            "disabled" => p.when(e, |e| e.disabled(true))?,
            "color" if is_text => later(e, &mut ink, p.color()?),
            "size" if is_text => later(e, &mut font.size, p.within(1.0, MOST_SIZE)?),
            "weight" if is_text => later(e, &mut font.weight, weight(&p)?),
            "lineHeight" if is_text => {
                let line = p.within(1.0, 4.0 * MOST_SIZE)?;
                later(e, &mut all.line, Some(line))
            }
            "tracking" if is_text => later(e, &mut all.tracking, p.within(-50.0, 50.0)?),
            "mono" if is_text => {
                font.family = if p.flag()? {
                    theme.mono.family
                } else {
                    font.family
                };
                e
            }
            "tabular" if is_text => later(e, &mut all.is_tabular, p.flag()?),
            "wrap" if is_text => p.when(e, El::wrap)?,
            "noWrap" if is_text => p.when(e, El::nowrap)?,
            "truncate" if is_text => p.when(e, El::truncate)?,
            "fadeOut" if is_text => p.when(e, El::truncate_fade)?,
            "maxLines" if is_text => e.max_lines(p.within(1.0, MOST)? as usize),
            "selectable" if is_text => p.when(e, |e| e.selectable(true))?,
            "textAlign" if is_text => {
                let to = [Align::Start, Align::Center, Align::End];
                e.align(to[p.one_of(&["start", "center", "end"])?])
            }
            "items" if own.kind == Kind::Rich => e,
            _ => {
                let off = OFF.iter().find(|(off, _)| off == name);
                return Err(match off {
                    Some((_, why)) => format!("a view has no '{name}': {why}"),
                    None => format!("it has no '{name}'. 'kea guide view' has all properties"),
                });
            }
        };
    }
    if is_text {
        font = font.lh(all.line.unwrap_or_else(|| row_of(font.size)));
        if all.tracking != 0.0 {
            font = font.tracking(all.tracking);
        }
        if all.is_tabular {
            font = font.features("'tnum' 1");
        }
        e = e.font(font).color(ink);
        if own.kind == Kind::Rich {
            e = rich(e, own, ink, theme)?;
        }
    }
    all.put_on(e, theme)
}

/// Cuts what is in it at all four sides. Of `clip_x` and `clip_y`, Rune takes only the last one.
fn cut(e: El, radius: f32) -> El {
    e.clip_corners([radius; 4])
}

/// What needs more than one property.
#[derive(Default)]
struct Later {
    border: (Option<f32>, Option<Color>),
    outline: (Option<f32>, Option<Color>),
    radius: f32,
    clips: bool,
    stops: Vec<(f32, Color)>,
    angle: f32,
    /// To the side, and up and down.
    scrolls: (bool, bool),
    sticks: bool,
    enter: Option<Presence>,
    exit: Option<Presence>,
    line: Option<f32>,
    tracking: f32,
    is_tabular: bool,
}

fn later<T>(e: El, place: &mut T, value: T) -> El {
    *place = value;
    e
}

impl Later {
    fn put_on(self, mut e: El, theme: &Theme) -> Got<El> {
        let line = rgb(theme.line);
        if self.radius > 0.0 {
            e = e.radius(self.radius);
        }
        if self.clips {
            e = cut(e, self.radius);
        }
        if let (width, color) = self.border
            && (width, color) != (None, None)
        {
            e = e.border(width.unwrap_or(1.0), color.unwrap_or(line));
        }
        if let (width, color) = self.outline
            && (width, color) != (None, None)
        {
            e = e.outline(width.unwrap_or(1.0), 0.0, color.unwrap_or(line));
        }
        if !self.stops.is_empty() {
            e = e.linear_gradient(self.angle.to_radians(), self.stops);
        }
        e = match self.scrolls {
            (true, true) => e.scroll_xy(),
            (true, false) => e.scroll_x(),
            (false, true) => e.scroll(ScrollSpec {
                stick_bottom: self.sticks,
            }),
            (false, false) => e,
        };
        if self.enter.is_none() && self.exit.is_none() {
            return Ok(e);
        }
        let usual = Transition::opacity();
        let enter = self.enter.unwrap_or(Presence {
            effect: usual.insertion,
            takes: None,
        });
        let exit = self.exit.unwrap_or(Presence {
            effect: usual.removal,
            takes: None,
        });
        let (insertion, removal) = (enter.effect, exit.effect);
        // In the window, all is there at once (`instant_changes`). This one moves when it comes and goes, and not when
        // its place changes.
        let e = e.animated_changes().frame_motion(Anim::INSTANT);
        let e = e.transition(Transition {
            insertion,
            removal,
            ..usual
        });
        Ok(e.transition_motion(
            enter.takes.unwrap_or(usual.springs.enter.into()),
            exit.takes.unwrap_or(usual.springs.exit.into()),
        ))
    }
}

struct Prop<'a> {
    name: &'a str,
    value: &'a Value,
    theme: &'a Theme,
}

enum Size {
    Points(f32),
    /// Of what is around it.
    Part(f32),
}

impl Prop<'_> {
    fn wants<T>(&self, what: &str) -> Got<T> {
        let is = match self.value {
            Value::Null => "NaN".to_owned(),
            value => value.to_string().chars().take(60).collect(),
        };
        Err(format!("'{}' is {what}, not {is}", self.name))
    }

    fn within(&self, least: f32, most: f32) -> Got<f32> {
        match self.value.as_f64().map(|n| n as f32) {
            Some(n) if (least..=most).contains(&n) => Ok(n),
            _ => self.wants(&format!("a number from {least} to {most}")),
        }
    }

    fn length(&self) -> Got<f32> {
        match self.value.as_str() {
            Some("row") => Ok(ROW),
            Some("edge") => Ok(EDGE),
            Some("step") => Ok(STEP),
            _ => match self.value.as_f64().map(|n| n as f32) {
                Some(n) if n.abs() <= MOST => Ok(n),
                _ => self.wants("a number of points, or \"row\", \"edge\", or \"step\""),
            },
        }
    }

    fn size(&self) -> Got<Size> {
        let part = match self.value.as_str() {
            Some("full") => Some(1.0),
            Some(part) => part
                .strip_suffix('%')
                .and_then(|n| n.parse::<f32>().ok())
                .map(|n| n / 100.0),
            None => None,
        };
        match part {
            Some(part) if (0.0..=100.0).contains(&part) => Ok(Size::Part(part)),
            Some(_) => self.wants("a part such as \"40%\""),
            None => (self.length().map(Size::Points))
                .or_else(|_| self.wants("a number of points, \"full\", or a part such as \"40%\"")),
        }
    }

    fn flag(&self) -> Got<bool> {
        self.value
            .as_bool()
            .map_or_else(|| self.wants("true or false"), Ok)
    }

    fn when(&self, e: El, does: impl FnOnce(El) -> El) -> Got<El> {
        Ok(if self.flag()? { does(e) } else { e })
    }

    fn text(&self) -> Got<&str> {
        self.value.as_str().map_or_else(|| self.wants("a text"), Ok)
    }

    fn one_of(&self, names: &[&str]) -> Got<usize> {
        let nth = self
            .value
            .as_str()
            .and_then(|own| names.iter().position(|name| *name == own));
        nth.map_or_else(|| self.wants(&format!("one of {}", names.join(", "))), Ok)
    }

    fn color(&self) -> Got<Color> {
        let own = self.value.as_str().and_then(|own| color(own, self.theme));
        own.map_or_else(
            || {
                self.wants(&format!(
                    "a colour: {}, \"done/20\" for 20 % of one, or \"#rrggbb\"",
                    NAMES.join(", ")
                ))
            },
            Ok,
        )
    }

    /// An object with these numbers. What is not there is `None`.
    fn fields<const N: usize>(&self, names: [&str; N]) -> Got<[Option<f32>; N]> {
        let what = format!("an object with {}, in points", names.join(", "));
        let Some(own) = self.value.as_object() else {
            return self.wants(&what);
        };
        if own.keys().any(|name| !names.contains(&&name[..])) {
            return self.wants(&what);
        }
        let mut all = [None; N];
        for (place, name) in all.iter_mut().zip(names) {
            if let Some(value) = own.get(name) {
                *place = Some(
                    Prop { value, ..*self }
                        .length()
                        .or_else(|_| self.wants(&what))?,
                );
            }
        }
        Ok(all)
    }

    /// The same distance from one colour to the next.
    fn stops(&self) -> Got<Vec<(f32, Color)>> {
        let all = self
            .value
            .as_array()
            .filter(|all| (2..=MOST_STOPS).contains(&all.len()));
        let Some(all) = all else {
            return self.wants("a list of 2 to 16 colours");
        };
        let last = (all.len() - 1) as f32;
        let stop = |(nth, value)| Ok((nth as f32 / last, Prop { value, ..*self }.color()?));
        all.iter().enumerate().map(stop).collect()
    }
}

const NAMES: [&str; 18] = [
    "ink",
    "quiet",
    "surface",
    "floats",
    "sidebar",
    "hover",
    "chosen",
    "selected",
    "selection",
    "line",
    "active",
    "done",
    "warning",
    "info",
    "failed",
    "needs_you",
    "blue",
    "yellow",
];

/// Such as `done`, `done/20`, or `#ff8800`.
pub fn color(own: &str, theme: &Theme) -> Option<Color> {
    let (name, part) = match own.split_once('/') {
        Some((name, part)) => (name, part.parse::<u8>().ok().filter(|part| *part <= 100)?),
        None => (own, 100),
    };
    let color = match name {
        "ink" => rgb(theme.grounds.view.ink),
        "quiet" => rgb(theme.grounds.view.quiet),
        "surface" => rgb(theme.surface),
        "floats" => rgb(theme.floats),
        "sidebar" => rgb(theme.sidebar),
        "hover" => rgb(theme.grounds.plain(theme.grounds.view.hover)),
        "chosen" => rgb(theme.grounds.plain(theme.grounds.view.chosen)),
        "selected" => rgb(theme.selected),
        "selection" => rgb(theme.selection),
        "line" => rgb(theme.line),
        "active" => rgb(theme.active),
        "done" => rgb(theme.done),
        "warning" => rgb(theme.warning),
        "info" => rgb(theme.info),
        "failed" => rgb(theme.failed),
        "needs_you" => rgb(theme.needs_you),
        "blue" => rgb(theme.terminal[kea_client::theme::BLUE]),
        "yellow" => rgb(theme.terminal[kea_client::theme::YELLOW]),
        _ if name.starts_with('#') && matches!(name.len(), 7 | 9) => hex(name)?,
        _ => return None,
    };
    Some(match part {
        100 => color,
        part => color.alpha(f32::from(part) / 100.0),
    })
}

fn weight(p: &Prop) -> Got<f32> {
    let names = ["regular", "medium", "semibold", "bold"];
    match p.value.is_string() {
        true => Ok([p.theme.font.weight, p.theme.medium.weight, 600.0, 700.0][p.one_of(&names)?]),
        false => p.within(100.0, 900.0),
    }
}

fn cursor(p: &Prop) -> Got<Cursor> {
    let names = [
        "default",
        "pointer",
        "text",
        "grab",
        "grabbing",
        "not-allowed",
        "move",
        "crosshair",
        "ew-resize",
        "ns-resize",
    ];
    let all = [
        Cursor::Default,
        Cursor::Pointer,
        Cursor::Text,
        Cursor::Grab,
        Cursor::Grabbing,
        Cursor::NotAllowed,
        Cursor::Move,
        Cursor::Crosshair,
        Cursor::ResizeEw,
        Cursor::ResizeNs,
    ];
    Ok(all[p.one_of(&names)?])
}

struct Presence {
    effect: Effect,
    takes: Option<Anim>,
}

/// `fade slide-up:12 spring:0.4`, as `@rune/ui` has it.
fn presence(p: &Prop, is_exit: bool) -> Got<Presence> {
    let what = "\"none\", or some of fade, scale:0.95, blur:2, slide-up:8, slide-down:8, slide-left:8, slide-right:8, spring:0.4, with spaces between";
    let own = p.value.as_str().unwrap_or_default().trim();
    if own == "none" {
        return Ok(Presence {
            effect: Effect::IDENTITY,
            takes: Some(Anim::INSTANT),
        });
    }
    let mut all = Presence {
        effect: Effect::IDENTITY,
        takes: None,
    };
    if own.is_empty() {
        return p.wants(what);
    }
    for part in own.split_whitespace() {
        let (name, amount) = part
            .split_once(':')
            .map_or((part, None), |(name, n)| (name, Some(n)));
        let amount = match amount.map(str::parse::<f32>) {
            None => None,
            Some(Ok(n)) if n.is_finite() && n.abs() <= MOST => Some(n),
            Some(_) => return p.wants(what),
        };
        // What goes away goes on in the way that what comes began.
        let slide = |x: f32, y: f32| {
            let far = amount.unwrap_or(8.0) * if is_exit { 1.0 } else { -1.0 };
            Effect {
                offset: Vec2::new(x * far, y * far),
                ..Effect::IDENTITY
            }
        };
        all.effect = all.effect.combined(match name {
            "fade" => Effect::opacity(amount.unwrap_or(0.0).clamp(0.0, 1.0)),
            "scale" => Effect::scale(amount.unwrap_or(0.95).clamp(0.01, MOST_SCALE)),
            "blur" => Effect::blur(amount.unwrap_or(1.5).clamp(0.0, MOST_BLUR)),
            "slide-up" => slide(0.0, -1.0),
            "slide-down" => slide(0.0, 1.0),
            "slide-left" => slide(-1.0, 0.0),
            "slide-right" => slide(1.0, 0.0),
            "spring" => {
                all.takes = Some(Spring::new(amount.unwrap_or(0.3).clamp(0.01, 60.0), 0.0).into());
                continue;
            }
            _ => return p.wants(what),
        });
    }
    Ok(all)
}

/// `spin:2`, `slide:1:0.5:0`, or `blink:1:0.3`, as `@rune/ui` has it. The first number: how many seconds. It slides by
/// parts of its own size.
fn looping(p: &Prop) -> Got<LoopSpec> {
    let what = "\"spin:<seconds>\", \"slide:<seconds>:<x>:<y>\" (x and y in its own widths and heights, at most 100), or \"blink:<seconds>:<lowest opacity>\"";
    let own = p.value.as_str().unwrap_or_default();
    let mut parts = own.split(':');
    let kind = parts.next().unwrap_or_default();
    let numbers: Result<Vec<f64>, _> = parts.map(str::parse).collect();
    match (kind, numbers.as_deref()) {
        (_, Ok([time, ..])) if !(0.05..=3600.0).contains(time) => p.wants(what),
        ("spin", Ok([time])) => Ok(LoopSpec::rotation(*time)),
        ("slide", Ok([time, x, y])) if [x, y].iter().all(|n| n.abs() <= MOST_SLIDE) => {
            Ok(LoopSpec::slide(*time, [0.0, 0.0], [*x as f32, *y as f32]))
        }
        ("blink", Ok([time, low])) if (0.0..=1.0).contains(low) => {
            Ok(LoopSpec::opacity(*time, 0.0, *low as f32, 1.0))
        }
        _ => p.wants(what),
    }
}

/// The parts of a `<rich>`. Without one, it has only words.
fn items(own: &Own) -> &[Value] {
    own.props
        .get("items")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn words_of(item: &Value) -> String {
    super::safe(item.get("text").and_then(Value::as_str).unwrap_or_default())
}

fn content(own: &Own) -> String {
    match items(own) {
        [] => said(&own.children),
        items => items.iter().map(words_of).collect(),
    }
}

/// The links that somebody gets with the key of a link held, in a text that has no use of its own for a click on one.
pub fn mark(e: El, own: &Own, base: &Base, theme: &Theme) -> El {
    let mut begin = 0;
    let named = items(own).iter().filter_map(|item| {
        let from = begin;
        begin += words_of(item).len();
        Some((from..begin, item.get("href")?.as_str()?.to_owned()))
    });
    let named: Vec<_> = named.collect();
    links::mark(e, &content(own), &named, std::iter::empty(), base, theme)
}

fn rich(mut e: El, own: &Own, ink: Color, theme: &Theme) -> Got<El> {
    let hears = own.hears(Event::Link).is_some();
    let (mut spans, mut strikes) = (Vec::new(), Vec::new());
    let mut begin = 0;
    let nothing = Map::new();
    for item in items(own) {
        let end = begin + words_of(item).len();
        let mut span = Span::new(begin, end);
        let item = item.as_object().unwrap_or(&nothing);
        let is_ref = item.contains_key("href");
        let mut color = if is_ref { rgb(theme.active) } else { ink };
        for (name, value) in item {
            let p = Prop { name, value, theme };
            match &name[..] {
                "text" => {}
                "color" => color = p.color()?,
                "bold" if p.flag()? => span = span.weight(700.0),
                "italic" if p.flag()? => span = span.italic(),
                "mono" if p.flag()? => span = span.mono(),
                "bold" | "italic" | "mono" => {}
                "weight" => span = span.weight(weight(&p)?),
                "size" => span = span.size(p.within(1.0, MOST_SIZE)?),
                "underline" | "strike" => {}
                "href" => {
                    let href = p.text()?;
                    if !hears && !is_link(href) {
                        return p.wants(
                            "an address with http:// or https://, or the <rich> has 'onLink'",
                        );
                    }
                    let link = Link::new(begin..end, href);
                    // What the plugin does with it, it can say itself.
                    e = e.link(if hears { link } else { link.help(href) });
                }
                _ => {
                    return Err(format!(
                        "a part of it has no '{name}'. It has text, color, bold, weight, italic, mono, size, underline, strike, href"
                    ));
                }
            }
        }
        let is = |name: &str| {
            item.get(name)
                .is_some_and(|value| value != &Value::Bool(false))
        };
        if is("underline") {
            span = span.underline(color);
        }
        if is("strike") {
            strikes.push((begin, end, Some(color)));
        }
        spans.push(span.color(color));
        begin = end;
    }
    Ok(e.spans(spans).strikes(strikes))
}

/// Of the path of a shape, in bytes.
const MOST_PATH: usize = 64 << 10;

/// The path goes from the numbers of its `viewBox` to the size of the element, and its line keeps its width.
fn shape(own: &Own, theme: &Theme) -> Got<El> {
    let prop = |name: &'static str| {
        let value = own.props.get(name);
        value.map(|value| Prop { name, value, theme })
    };
    let Some(d) = prop("d") else {
        return Err("it needs 'd', a path as in SVG, such as \"M0 10 L10 0\"".to_owned());
    };
    let path = d.text()?;
    if path.len() > MOST_PATH {
        return Err("'d' has more than 64 KB".to_owned());
    }
    // The path would end at the first thing that is wrong, and nobody would know why.
    let is_wrong =
        |c: char| !(c.is_ascii_digit() || " \t\n\r,.+-eEMmLlHhVvCcSsQqTtAaZz".contains(c));
    if let Some(at) = path.find(is_wrong) {
        let near: String = path[path.floor_char_boundary(at.saturating_sub(8))..]
            .chars()
            .take(16)
            .collect();
        return Err(format!(
            "'d' has something in it that is no path, near \"{near}\". Is a number missing?"
        ));
    }
    let path = Path::from_svg(path);
    if path.is_empty() {
        return d.wants("a path as in SVG, such as \"M0 10 L10 0\"");
    }
    let Some(view) = prop("viewBox") else {
        return Err(
            "it needs 'viewBox', such as \"0 0 100 40\": the numbers that its path has room in"
                .to_owned(),
        );
    };
    let numbers = view.text()?.split_whitespace().map(str::parse::<f32>);
    let numbers: Result<Vec<_>, _> = numbers.collect();
    let (w, h) = match numbers.as_deref() {
        Ok(&[0.0, 0.0, w, h]) if (0.01..=MOST).contains(&w) && (0.01..=MOST).contains(&h) => (w, h),
        _ => return view.wants("\"0 0 <width> <height>\""),
    };
    let stroke = prop("stroke").map(|p| p.color()).transpose()?;
    let width = prop("strokeWidth").map_or(Ok(1.5), |p| p.within(0.0, 1000.0))?;
    let fill = match prop("fill") {
        Some(p) => Some(p.color()?),
        None if stroke.is_none() => Some(rgb(theme.ink)),
        None => None,
    };
    let e = canvas_with(move |_, _| {
        let mut shape = Shape::new().view_box(w, h);
        if let Some(fill) = fill {
            shape = shape.fill_path(&path, fill);
        }
        if let Some(stroke) = stroke {
            shape = shape.stroke_path(&path, width, LineCap::Round, stroke);
        }
        shape
    });
    Ok(sized(e, own, [w, h]))
}

/// The side that the view does not give follows from the other one. A `pin` on both sides gives it too.
fn sized(e: El, own: &Own, [w, h]: [f32; 2]) -> El {
    let pin = |side: &str| {
        own.props
            .get("pin")
            .is_some_and(|pin| pin.get(side).is_some())
    };
    let has_w = own.props.contains_key("w") || pin("left") && pin("right");
    let has_h = own.props.contains_key("h") || pin("top") && pin("bottom");
    match (has_w, has_h) {
        (true, true) => e,
        (false, false) => e.w(w).h(h),
        _ => e.aspect_ratio(w / h),
    }
}

fn picture(own: &Own, with: &With) -> Got<El> {
    let theme = with.theme;
    let Some(value) = own.props.get("src") else {
        return Err("it needs 'src', a PNG or JPEG in the folder of the plugin".to_owned());
    };
    let src = Prop {
        name: "src",
        value,
        theme,
    };
    let src = src.text()?;
    let fit = match own.props.get("fit") {
        None => 0,
        Some(value) => Prop {
            name: "fit",
            value,
            theme,
        }
        .one_of(&["cover", "contain"])?,
    };
    let fit = [SurfaceFit::Fill, SurfaceFit::Fit][fit];
    Ok(match with.pictures.get(src) {
        Some(Picture::There(image)) => {
            let size = image.intrinsic_size().unwrap_or([1.0, 1.0]);
            sized(el().pixels_fit(image.pixels(), fit), own, size)
        }
        Some(Picture::Not(why)) => {
            let says = text(super::safe(&format!("{src}: {why}")));
            // In the room of the picture, and not over what is beside it.
            let says = says.font(theme.font).color(rgb(theme.quiet));
            cut(el(), 0.0).child(says.wrap().w_full().min_w(0.0))
        }
        Some(Picture::Waits(_) | Picture::Reads(_)) | None => el(),
    }
    .role("img"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    /// What is in no brackets and no quotes.
    fn outside(text: &str) -> String {
        let (mut depth, mut is_quoted) = (0, false);
        let is_outside = |c: &char| {
            match c {
                '"' => is_quoted = !is_quoted,
                '(' | '{' | '[' if !is_quoted => depth += 1,
                ')' | '}' | ']' if !is_quoted => depth -= 1,
                _ => return depth == 0 && !is_quoted,
            }
            false
        };
        text.chars().filter(is_outside).collect()
    }

    /// An agent knows only the guide, and a property that is in one of them only helps nobody.
    #[test]
    fn the_guide_names_each_property_and_no_other() {
        let guide = include_str!("../../../kea/skill/view.md");
        let (elements, rest) = guide.split_once("\nALL OF THEM TAKE").unwrap();
        let (all, _) = rest.split_once("\nEVENTS:").unwrap();
        // The first word of a line says what they are for.
        let lines = all.lines().skip(1).filter(|line| line.starts_with(' '));
        let mut said: String = lines.map(|line| format!("{} ", &line[12..])).collect();
        for tag in ["<shape ", "<picture ", "<rich "] {
            let own = elements.split_once(&format!("\n  {tag}")).unwrap().1;
            said += &outside(own).split_once('>').unwrap().0.replace('=', " ");
            said += " ";
        }
        let said = outside(&said);
        let names = said.split([' ', ',', '=', '.', '\n']);
        // The key is not for the look.
        let said: BTreeSet<_> = names.filter(|name| !["", "key"].contains(name)).collect();

        let own = include_str!("look.rs")
            .split_once("\npub fn look(")
            .unwrap()
            .1;
        let own = own.split_once("\n}\n").unwrap().0;
        let arms = own
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with('"'));
        let names = arms.flat_map(|line| {
            let end = line.find("=>").into_iter().chain(line.find(" if "));
            let names = &line[..end.min().unwrap_or(line.len())];
            names.split('"').skip(1).step_by(2)
        });
        assert_eq!(said, names.collect());
    }
}
