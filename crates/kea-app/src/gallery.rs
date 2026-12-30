//! An image of a terminal, large over the whole window, and from there the others of its pane, in the order in which
//! they came. Kea shows it, so the program in the pane hears nothing of it.
//!
//! An agent shows small ones and has them larger in its conversation. Then the gallery is of those: it opens with the small
//! one, and goes over when it knows which one is the same.
//!
//! The zoom and the moving are Rune's own [`ImageZoom`], as in the image view of OpenCode. A notch of a mouse wheel zooms
//! as in its view for diagrams.

use kea_client::{ImageStep, PaneId, PaneImage};
use kea_term::Name;
use rune::{
    Cursor, Drag, El, Icon, Key, KeyEvent, MagnifyEvent, Phase, Tx, WheelEvent, el, icon, text,
};
use rune_kit_core::ImageZoom;
use rune_kit_core::image_zoom::{KEY, math::wheel_zoom_factor};
use serde_json::{Map, json};

use crate::choice::UNREAD;
use crate::draw::rgb;
use crate::keys::key;
use crate::layout::{self, EDGE, STEP, TITLE, round};
use crate::leader::Leader;
use crate::link::{Answer, Ended};
use crate::machine::{At, On};
use crate::running::{Running, What};
use crate::shortcuts::InList;
use crate::terminal::Terminal;
use crate::theme::Theme;
use crate::window::{Hears, Window, cross};
use crate::{ground, image};

/// Around an image that fits, for what stands beside it: above and below, and at each side.
const FREE: (f32, f32) = (TITLE + STEP, 56.0);
/// A small image gets larger to fit, up to so many times. More would show only its squares.
const GROWS: f32 = 8.0;
/// How much of the window the ground takes away.
const DIM: f32 = 0.95;
/// The same of a large image, behind what stands over it. Beside the image one does not see it.
const BEHIND: f32 = 0.7;
/// A notch of the wheel, in the points that Rune counts for the zoom: a fifth larger.
const NOTCH: f32 = 20.0;
/// A button at a side.
const ARROW: f32 = 40.0;

static BACK: Icon = Icon::svg(
    "image-back",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M10 3 5 8l5 5"/></svg>"#,
);
static FORWARD: Icon = Icon::svg(
    "image-forward",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m6 3 5 5-5 5"/></svg>"#,
);

/// So many images of a conversation are looked at, to find the one that is the same.
const LOOKS_AT: usize = 64;

#[derive(Clone)]
struct One {
    name: Name,
    /// In pixels. `None`: nobody said it yet.
    size: Option<(u32, u32)>,
}

/// What the gallery waits for.
enum Waits {
    /// The server says which images the pane has.
    Lists(Answer),
    /// The window looks which one of the `larger` ones is open. When it is none of them, there are the `small` ones.
    Finds {
        small: Vec<One>,
        larger: Vec<One>,
    },
    Nothing,
}

pub struct Gallery {
    /// The pane with the images. `None`: it is one from a file.
    pane: Option<On<PaneId>>,
    /// Until it is known which ones there are, and with an older server, only the one that opened.
    all: Vec<One>,
    at: usize,
    /// The person went back last, so the one before is the next one.
    goes_back: bool,
    waits: Waits,
    zoom: ImageZoom,
    /// When it opened, on the clock of the window.
    since: f64,
    /// A button went down here. The second half of the double click that opened it is not one.
    is_down: bool,
}

impl Gallery {
    fn step(&mut self, to: usize) {
        if to < self.all.len() && to != self.at {
            self.goes_back = to < self.at;
            self.at = to;
            self.zoom.reset();
            self.is_down = false;
        }
    }

    /// Goes over to these, where `open` is. `false`: it is not there.
    fn take(&mut self, all: Vec<One>, open: Name) -> bool {
        let Some(at) = all.iter().position(|one| one.name == open) else {
            return false;
        };
        (self.all, self.at) = (all, at);
        true
    }

    /// What the window does not have of this one and the next one.
    fn missing(&self) -> Vec<Name> {
        let next = match self.goes_back {
            true => self.at.checked_sub(1),
            false => Some(self.at + 1),
        };
        let both = [Some(self.at), next].into_iter().flatten();
        let names = both.filter_map(|at| Some(self.all.get(at)?.name));
        names.filter(|name| image::kept(*name).is_none()).collect()
    }

    /// `scale`: the pixels of a point. `trailing`: what the buttons of the window take at the top right.
    pub fn view(
        &self,
        (w, h): (f32, f32),
        scale: f32,
        trailing: f32,
        is_calm: bool,
        theme: &Theme,
    ) -> El {
        let behind = rgb(theme.surface).alpha(BEHIND);
        let one = &self.all[self.at];
        let pixels = image::kept(one.name);
        self.zoom.set_reduced_motion(is_calm);
        let size = pixels.as_ref().map(|pixels| pixels.size()).or(one.size);
        let shown = size.map(|size| {
            let (body, fitted) = self.zoom.measure_in(
                [w, h],
                [FREE.0, FREE.1, FREE.0, FREE.1],
                natural(size, scale, (w - 2.0 * FREE.1, h - 2.0 * FREE.0)),
            );
            let [x, y, w, h] = self.zoom.image_base_rect(body, fitted);
            let shown = el().absolute(x, y).size(w, h).fill(rgb(theme.surface));
            let shown = shown.live_offset(self.zoom.pan_live()).instant_changes();
            let shown = match &pixels {
                Some(pixels) => shown.pixels(pixels),
                None => shown,
            };
            ground::outlined(shown, theme).inert()
        });
        let count = self.all.len();
        let says = match count {
            1 => "Image".to_owned(),
            _ => format!("Image {} of {count}", self.at + 1),
        };
        let number = (count > 1).then(|| {
            let says = text(format!("{} of {count}", self.at + 1));
            let says = says.font(theme.font).color(rgb(theme.quiet)).nowrap();
            let says = el().px(STEP).radius(round::PART).fill(behind).child(says);
            let says = el().h(TITLE).center().child(says);
            says.absolute(EDGE - STEP, 0.0).inert()
        });
        let arrow = |sign: &'static Icon, says: &str, to: usize, x: f32| {
            el().key(says.to_owned())
                .role("button")
                .label(says.to_owned())
                .absolute(x, (h - ARROW) / 2.0)
                .size(ARROW, ARROW)
                .center()
                .hover_group()
                .radius(round::CONTROL)
                .fill(behind)
                .hover_fill(ground::hover(theme))
                .press_fill(ground::pressed(theme))
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut Window, _: &mut Tx| {
                    s.in_gallery(|gallery| gallery.step(to));
                })
                .child(
                    icon(sign, layout::icon::FULL)
                        .color(rgb(theme.quiet))
                        .group_color(rgb(theme.ink)),
                )
        };
        let side = (FREE.1 - ARROW) / 2.0;
        let back = self.at.checked_sub(1);
        let back = back.map(|to| arrow(&BACK, "Previous image", to, side));
        let next = (self.at + 1 < count)
            .then(|| arrow(&FORWARD, "Next image", self.at + 1, w - side - ARROW));
        let close = cross("Close".to_owned(), true, theme)
            .fill(behind)
            .cursor(Cursor::Pointer)
            .on_press(|s: &mut Window, _: &mut Tx| s.close_gallery());
        let close = el()
            .absolute(
                w - trailing.max(EDGE - STEP) - STEP - layout::SMALL_BUTTON,
                0.0,
            )
            .h(TITLE)
            .center()
            .child(close);
        let cursor = match (self.zoom.zoomed(), self.zoom.dragging()) {
            (false, _) => Cursor::Default,
            (true, false) => Cursor::Grab,
            (true, true) => Cursor::Grabbing,
        };
        el().key(KEY)
            .role("dialog")
            .label(says)
            .absolute(0.0, 0.0)
            .size(w, h)
            .fill(rgb(theme.surface).alpha(DIM))
            .cursor(cursor)
            .on_drag(|s: &mut Window, drag: &mut Drag, tx: &mut Tx| s.press_in_gallery(drag, tx))
            .on_wheel(|s: &mut Window, event: WheelEvent, tx| {
                s.in_gallery(|gallery| gallery.wheel(event, tx));
                true
            })
            .on_magnify(|s: &mut Window, event: MagnifyEvent, tx| {
                s.in_gallery(|gallery| _ = gallery.zoom.magnify(event, tx));
                true
            })
            .children(shown)
            .children(number)
            .children(back)
            .children(next)
            .child(close)
    }

    /// Two fingers move it, and a notch of a mouse wheel zooms, as with Ctrl held.
    fn wheel(&mut self, event: WheelEvent, tx: &mut Tx) {
        if event.precise || event.touch || event.mods.ctrl {
            self.zoom.wheel(event, tx);
        } else {
            let notches = event.ticks.map_or(event.dy, |ticks| ticks * NOTCH);
            let scale = self.zoom.scale() * wheel_zoom_factor(-notches);
            self.zoom.zoom_at(scale, [event.x, event.y], tx);
        }
    }
}

fn named(images: Option<serde_json::Value>) -> Vec<One> {
    let images: Vec<PaneImage> = (images.map(serde_json::from_value))
        .and_then(Result::ok)
        .unwrap_or_default();
    let named = images.into_iter().filter_map(|one| {
        Some(One {
            name: one.image.parse().ok()?,
            size: Some((one.width, one.height)),
        })
    });
    named.collect()
}

/// Which of the `larger` ones can be this small one, the likely one first. They have its shape. Both lists have the same
/// order and the terminal lost some, so it is as far from the end as it is there, or further.
fn candidates(open: Name, small: &[One], larger: &[One]) -> Vec<Name> {
    let Some(at) = small.iter().position(|one| one.name == open) else {
        return Vec::new();
    };
    let is_so = |one: &&One| is_shape(one.size, small[at].size);
    let after = small[at + 1..].iter().filter(is_so).count();
    let all: Vec<_> = larger.iter().filter(is_so).map(|one| one.name).collect();
    let (before, rest) = all.split_at(all.len().saturating_sub(after));
    let likely = before.iter().rev().chain(rest);
    likely.take(LOOKS_AT).copied().collect()
}

/// Whether one of these is the other one in another size. Each side of the small one is a whole number.
fn is_shape(one: Option<(u32, u32)>, small: Option<(u32, u32)>) -> bool {
    let (Some((width, height)), Some((w, h))) = (one, small) else {
        return false;
    };
    let [width, height, w, h] = [width, height, w, h].map(u64::from);
    (width * h).abs_diff(height * w) <= width + height
}

/// How large an image is at its real size, in points: one of its pixels on one of the screen. A small one is so much
/// larger that it fits.
fn natural((width, height): (u32, u32), scale: f32, (w, h): (f32, f32)) -> [f32; 2] {
    let (width, height) = (width as f32 / scale, height as f32 / scale);
    let grows = (w / width).min(h / height).clamp(1.0, GROWS);
    [width * grows, height * grows]
}

fn terminal(running: &[Running], pane: On<PaneId>) -> Option<&Terminal> {
    let running = running.iter().find(|running| running.id == pane)?;
    match &running.what {
        What::Terminal(terminal) => Some(terminal),
        _ => None,
    }
}

impl Window {
    /// Opens this image, when the shown tab has the pane.
    pub fn open_image(&mut self, pane: On<PaneId>, name: Name, now: f64) {
        if self.shown_pane(pane).is_none() {
            return;
        }
        let args = Map::from_iter([("pane".to_owned(), json!(pane.id))]);
        // Without an answer, there is only this one.
        let lists = self.call("image.list", pane.machine, None, args);
        let waits = lists.map_or(Waits::Nothing, Waits::Lists);
        self.open_gallery(Some(pane), name, waits, now);
    }

    /// Shows an image from a file, which the window has.
    pub fn show_image(&mut self, name: Name, now: f64) {
        self.open_gallery(None, name, Waits::Nothing, now);
    }

    fn open_gallery(&mut self, pane: Option<On<PaneId>>, name: Name, waits: Waits, now: f64) {
        self.composed.clear();
        self.hear(Hears::Gallery(Box::new(Gallery {
            pane,
            all: vec![One { name, size: None }],
            at: 0,
            goes_back: false,
            waits,
            zoom: ImageZoom::new(),
            since: now,
            is_down: false,
        })));
    }

    /// The keys go back to the pane.
    pub fn close_gallery(&mut self) {
        if let Hears::Gallery(gallery) = &self.hears {
            if let Some(pane) = gallery.pane {
                self.ask_large(pane, Vec::new());
                if let Some(terminal) = terminal(&self.running, pane) {
                    terminal.stop_finding();
                }
            }
            self.hear(Hears::Leader(Leader::Ended));
        }
    }

    fn in_gallery(&mut self, does: impl FnOnce(&mut Gallery)) {
        if let Hears::Gallery(gallery) = &mut self.hears {
            does(gallery);
        }
    }

    fn ask_large(&self, pane: On<PaneId>, names: Vec<Name>) {
        if let Some(terminal) = terminal(&self.running, pane) {
            terminal.ask_large(names);
        }
    }

    fn press_in_gallery(&mut self, drag: &Drag, tx: &mut Tx) {
        let Hears::Gallery(gallery) = &mut self.hears else {
            return;
        };
        if drag.phase == Phase::Down {
            gallery.is_down = tx.clock() >= gallery.since + UNREAD;
        }
        if gallery.is_down && gallery.zoom.press(drag, true, tx) {
            self.close_gallery();
        }
    }

    pub fn key_in_gallery(&mut self, event: &KeyEvent, tx: &mut Tx) {
        let does = key(event).and_then(|key| self.shortcuts.now.in_list(&key));
        let Hears::Gallery(gallery) = &mut self.hears else {
            return;
        };
        match &event.key {
            Key::Left => gallery.step(gallery.at.wrapping_sub(1)),
            Key::Right => gallery.step(gallery.at + 1),
            Key::Text(typed) if typed == "+" || typed == "=" => gallery.zoom.zoom_in(tx),
            Key::Text(typed) if typed == "-" => gallery.zoom.zoom_out(tx),
            Key::Text(typed) if typed == "0" => gallery.zoom.fit(tx),
            Key::Escape => self.close_gallery(),
            _ if does == Some(InList::Close) => self.close_gallery(),
            _ => {}
        }
    }

    /// What came for the large image: a command, the list of the server, the next step of a zoom. Gives whether there is
    /// something new to draw.
    pub fn look_at_gallery(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut is_new = false;
        for at in (0..self.machines.len()).map(At) {
            while let Ok(step) = self.machines[at.0].link.images.try_recv() {
                // As with the tab that a command wants: only the machine of the shown tab may ask for it.
                if self.at().is_some_and(|tab| tab.machine == at) {
                    self.take_step(at, step, now);
                    is_new = true;
                }
            }
        }
        let Hears::Gallery(gallery) = &self.hears else {
            return is_new;
        };
        // It has all that it shows.
        let Some(pane) = gallery.pane else {
            return is_new | self.glide_gallery(now, tx);
        };
        // Somebody closed the pane, or a command went to another tab.
        if self.shown_pane(pane).is_none() {
            self.close_gallery();
            return true;
        }
        let Hears::Gallery(gallery) = &mut self.hears else {
            return is_new;
        };
        let terminal = terminal(&self.running, pane);
        let open = gallery.all[gallery.at].name;
        if let Waits::Lists(lists) = &mut gallery.waits
            && let Some(ended) = lists.take()
        {
            gallery.waits = Waits::Nothing;
            let (small, larger) = match ended {
                Ended::Did(mut result) => {
                    let mut images = |which| named(result.remove(which));
                    (images("images"), images("larger"))
                }
                Ended::Refused(_) | Ended::Lost => Default::default(),
            };
            let among = candidates(open, &small, &larger);
            match terminal {
                Some(terminal) if !among.is_empty() => {
                    terminal.find_larger(open, among);
                    gallery.waits = Waits::Finds { small, larger };
                }
                _ => is_new |= gallery.take(small, open),
            }
        }
        if let Waits::Finds { small, larger } = &mut gallery.waits
            && let Some(found) = terminal.and_then(Terminal::found_larger)
        {
            let (small, larger) = (std::mem::take(small), std::mem::take(larger));
            gallery.waits = Waits::Nothing;
            is_new |= match found {
                Some(name) => gallery.take(larger, name),
                None => gallery.take(small, open),
            };
        }
        let missing = gallery.missing();
        self.ask_large(pane, missing);
        is_new | self.glide_gallery(now, tx)
    }

    /// The next step of a zoom.
    fn glide_gallery(&mut self, now: f64, tx: &mut Tx) -> bool {
        match &mut self.hears {
            Hears::Gallery(gallery) if gallery.zoom.gliding() => gallery.zoom.poll(now, tx),
            _ => false,
        }
    }

    fn take_step(&mut self, machine: At, step: ImageStep, now: f64) {
        if let ImageStep::Open { pane, image } = &step
            && let Ok(name) = image.parse()
        {
            return self.open_image(machine.on(*pane), name, now);
        }
        let Hears::Gallery(gallery) = &mut self.hears else {
            return;
        };
        match step {
            ImageStep::Next => gallery.step(gallery.at + 1),
            ImageStep::Previous => gallery.step(gallery.at.wrapping_sub(1)),
            ImageStep::First => gallery.step(0),
            ImageStep::Last => gallery.step(gallery.all.len() - 1),
            ImageStep::Close => self.close_gallery(),
            ImageStep::Open { .. } | ImageStep::Unknown => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_image_is_first_looked_for_where_the_order_has_it() {
        let one = |n: u8, size| One {
            name: Name::of_file(&[n]),
            size: Some(size),
        };
        let (page, thumb) = ((2576, 1424), (492, 272));
        let larger = [
            one(1, page),
            one(2, page),
            one(3, (644, 2576)),
            one(4, page),
            one(5, page),
        ];
        // The terminal lost the first one and the fourth one.
        let small = [one(12, thumb), one(13, (68, 272)), one(15, thumb)];
        let looks = |n: u8| candidates(Name::of_file(&[n]), &small, &larger);
        let names = |all: &[u8]| all.iter().map(|n| Name::of_file(&[*n])).collect::<Vec<_>>();
        assert_eq!(looks(15), names(&[5, 4, 2, 1]));
        assert_eq!(looks(12), names(&[4, 2, 1, 5]));
        assert_eq!(looks(13), names(&[3]));
        assert_eq!(looks(9), names(&[]));
    }
}
