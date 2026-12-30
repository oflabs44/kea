//! The images that programs show in terminals, ready to draw.
//!
//! They are kept for the whole window by their names, which are made of their pixels. So the server of a pane sends an
//! image once, also when its tab is hidden and comes back, or when two panes show the same one.
//!
//! Adapted from Kea v1 (branch `terminal-images`, `src/picture.rs`, see `NOTICE.md`).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kea_client::{Before, Error as Failed};
use kea_term::{Error, Image, ImageHas, Layer, Name, Piece, Screen};
use rune::{El, Pixels, PixelsWrap, el};
use tokio::sync::Notify;

/// The most memory for them, in bytes. Those that nobody drew for the longest time go first. Rune keeps 96 MB for the
/// window, and what is over that would come and go.
const MOST: usize = 64 << 20;
/// One that did not come, or had to go at once, is asked for again after this at the earliest.
const AGAIN: Duration = Duration::from_secs(10);

struct Kept {
    pixels: Pixels,
    bytes: usize,
    /// The higher, the later it was drawn.
    used: u64,
}

#[derive(Default)]
struct Images {
    kept: HashMap<Name, Kept>,
    /// The name of an image in a terminal here, by its generation there. No two terminals have the same.
    names: HashMap<u64, Name>,
    uses: u64,
}

fn images() -> MutexGuard<'static, Images> {
    static IMAGES: LazyLock<Mutex<Images>> = LazyLock::new(Mutex::default);
    IMAGES.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Images {
    fn put(&mut self, name: Name, image: Image) {
        let bytes = image.rgba.len();
        self.uses += 1;
        let used = self.uses;
        let pixels = Pixels::from_rgba(image.width, image.height, image.rgba);
        let kept = Kept {
            pixels,
            bytes,
            used,
        };
        self.kept.insert(name, kept);
        while self.kept.values().map(|one| one.bytes).sum::<usize>() > MOST {
            let oldest = self.kept.iter().min_by_key(|(_, one)| one.used);
            let Some(oldest) = oldest.map(|(name, _)| *name) else {
                return;
            };
            self.kept.remove(&oldest);
        }
    }
}

/// This image, when the window has it. It counts as drawn now.
pub fn kept(name: Name) -> Option<Pixels> {
    let images = &mut *images();
    images.uses += 1;
    let kept = images.kept.get_mut(&name)?;
    kept.used = images.uses;
    Some(kept.pixels.clone())
}

/// Takes the images of a terminal that are new in it. The window does not wait for this: it can take long.
pub fn look(screen: &Screen) -> Result<(), Error> {
    for (id, generation) in screen.images()? {
        if images().names.contains_key(&generation) {
            continue;
        }
        let name = match screen.image(id)? {
            None => continue,
            Some(ImageHas::Name(name)) => name,
            Some(ImageHas::Pixels(image)) => {
                let name = image.name();
                images().put(name, image);
                name
            }
        };
        images().names.insert(generation, name);
    }
    Ok(())
}

/// The images that a pane shows and the window does not have.
#[derive(Default)]
pub struct Wants {
    names: Mutex<Names>,
    news: Notify,
}

#[derive(Default)]
struct Names {
    /// Those that show now, from the top. One that scrolled away is not asked for.
    missing: Vec<Name>,
    /// For the large view over the window. They come first.
    large: Vec<Name>,
    asked: HashMap<Name, Instant>,
}

impl Wants {
    fn names(&self) -> MutexGuard<'_, Names> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What is missing in what the pane draws now.
    pub fn ask(&self, missing: Vec<Name>) {
        let has_some = !missing.is_empty();
        self.names().missing = missing;
        if has_some {
            self.news.notify_one();
        }
    }

    /// The same for the large view. Empty: it closed, or has all.
    pub fn ask_large(&self, missing: Vec<Name>) {
        let has_some = !missing.is_empty();
        self.names().large = missing;
        if has_some {
            self.news.notify_one();
        }
    }

    fn next(&self) -> Option<Name> {
        let names = &mut *self.names();
        names.asked.retain(|_, at| at.elapsed() < AGAIN);
        let is_new = |name: &&Name| !names.asked.contains_key(name);
        let next = (names.large.iter().chain(&names.missing))
            .find(is_new)
            .copied()?;
        names.asked.insert(next, Instant::now());
        Some(next)
    }

    /// Gets them, one after the other, until the connection ends. `came`: there is something new to draw.
    pub async fn get(&self, before: &Before, came: impl Fn()) -> Failed {
        loop {
            let Some(name) = self.next() else {
                self.news.notified().await;
                continue;
            };
            // Another pane can have it by now.
            if !images().kept.contains_key(&name) {
                match before.image(name.to_string()).await {
                    Ok(png) => {
                        let image = png.and_then(|png| Image::from_png(&png).ok());
                        if let Some(image) = image.filter(|image| image.name() == name) {
                            images().put(name, image);
                        }
                    }
                    // The program showed others since.
                    Err(Failed::Refused(_)) => {}
                    Err(e) => return e,
                }
            }
            came();
        }
    }
}

/// What to draw below the text and above it, and what is missing.
#[derive(Default)]
pub struct Drawn {
    pub below: Vec<El>,
    pub above: Vec<El>,
    pub missing: Vec<Name>,
    /// Each one that a click can open, and its place in cells. What lies over another comes later.
    pub places: Vec<(Name, [f32; 4])>,
}

/// The images in these rows, from the top left of the first one. `cell`: its size in points.
pub fn draw<'a>(rows: impl Iterator<Item = &'a [Piece]>, cell: (f32, f32)) -> Drawn {
    let mut drawn = Drawn::default();
    let mut all = joined(rows);
    if all.is_empty() {
        return drawn;
    }
    all.sort_by_key(|piece| piece.z);
    let images = &mut *images();
    images.uses += 1;
    for piece in all {
        let Some(name) = images.names.get(&piece.generation) else {
            continue;
        };
        drawn.places.push((*name, piece.place));
        let Some(kept) = images.kept.get_mut(name) else {
            drawn.missing.push(*name);
            continue;
        };
        kept.used = images.uses;
        let [x, y, w, h] = piece.place;
        let place = [x * cell.0, y * cell.1, w * cell.0, h * cell.1];
        let whole = whole(place, piece.source, kept.pixels.size());
        let shown = el().size(place[2], place[3]);
        let shown = shown.pixels_wrap(&kept.pixels, whole, PixelsWrap::Extend);
        let to = match piece.layer {
            Layer::BelowText => &mut drawn.below,
            Layer::AboveText => &mut drawn.above,
        };
        to.push(shown.inert().absolute(place[0], place[1]));
    }
    drawn
}

/// Where the whole image goes, from the corner of the part of it that shows.
fn whole(
    [_, _, w, h]: [f32; 4],
    [left, top, wide, high]: [f32; 4],
    (width, height): (u32, u32),
) -> [f32; 4] {
    let (width, height) = (width as f32, height as f32);
    // The rows of a small image are rounded up, so together they can go past its end.
    let high = high.min(height - top).max(1.0);
    let (x, y) = (w / wide, h / high);
    [-left * x, -top * y, width * x, height * y]
}

/// One piece for each image, from those of its rows, so that no seam shows between them.
fn joined<'a>(rows: impl Iterator<Item = &'a [Piece]>) -> Vec<Piece> {
    let mut all: Vec<Piece> = Vec::new();
    // The pieces that end with the row before, by their place in `all`.
    let mut above: Vec<usize> = Vec::new();
    for (row, pieces) in rows.enumerate() {
        let mut here = Vec::with_capacity(pieces.len());
        for piece in pieces {
            let mut piece = *piece;
            piece.place[1] += row as f32;
            let goes_on = above.iter().copied().find(|at| {
                let before = &all[*at];
                let sides = |one: &Piece| (one.place[0], one.place[2], one.source[0], one.source[2]);
                (before.generation, before.layer, before.z) == (piece.generation, piece.layer, piece.z)
                    && sides(before) == sides(&piece)
                    && (before.place[1] + before.place[3] - piece.place[1]).abs() < 0.01
                    // Rows of a small image can be rounded to the pixel beside.
                    && (before.source[1] + before.source[3] - piece.source[1]).abs() <= 1.0
            });
            here.push(match goes_on {
                Some(at) => {
                    let before = &mut all[at];
                    before.place[3] = piece.place[1] + piece.place[3] - before.place[1];
                    before.source[3] = piece.source[1] + piece.source[3] - before.source[1];
                    at
                }
                None => {
                    all.push(piece);
                    all.len() - 1
                }
            });
        }
        above = here;
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(left: f32, place: [f32; 2], source: [f32; 2]) -> Piece {
        Piece {
            generation: 1,
            layer: Layer::AboveText,
            z: 0,
            place: [left, place[0], 10.0, place[1]],
            source: [0.0, source[0], 100.0, source[1]],
        }
    }

    #[test]
    fn the_rows_of_an_image_are_one_and_a_row_that_is_covered_parts_them() {
        // It is in the middle of its cells, so it begins in the first row and not at its edge.
        let (a, b, c) = (
            piece(2.0, [0.25, 0.75], [0.0, 21.0]),
            piece(2.0, [0.0, 1.0], [21.0, 29.0]),
            // Rounded to the pixel beside.
            piece(2.0, [0.0, 1.0], [51.0, 29.0]),
        );
        let other = piece(20.0, [0.0, 1.0], [21.0, 29.0]);
        let ends = |rows: &[&[Piece]]| {
            let all = joined(rows.iter().copied()).into_iter();
            all.map(|one| (one.place, one.source[1], one.source[3]))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ends(&[&[a], &[b, other], &[c]]),
            [
                ([2.0, 0.25, 10.0, 2.75], 0.0, 80.0),
                ([20.0, 1.0, 10.0, 1.0], 21.0, 29.0),
            ]
        );
        assert_eq!(
            ends(&[&[a], &[], &[c]]),
            [
                ([2.0, 0.25, 10.0, 0.75], 0.0, 21.0),
                ([2.0, 2.0, 10.0, 1.0], 51.0, 29.0),
            ]
        );
    }

    #[test]
    fn a_part_of_an_image_is_drawn_from_the_whole() {
        // The lower half, twice as large as its pixels.
        let whole = whole([0.0, 0.0, 200.0, 80.0], [0.0, 40.0, 100.0, 40.0], (100, 80));
        assert_eq!(whole, [0.0, -80.0, 200.0, 160.0]);
    }

    #[test]
    fn the_images_that_nobody_drew_for_the_longest_time_go() {
        let mut images = Images::default();
        let image = |n: u8| Image {
            width: 2048,
            height: 2048,
            rgba: vec![n; 16 << 20],
        };
        let names: Vec<_> = (0..5).map(|n| image(n).name()).collect();
        for n in 0..4 {
            images.put(names[usize::from(n)], image(n));
        }
        images.uses += 1;
        images.kept.get_mut(&names[0]).unwrap().used = images.uses;
        images.put(names[4], image(4));
        let has: Vec<_> = names
            .iter()
            .map(|name| images.kept.contains_key(name))
            .collect();
        assert_eq!(has, [true, false, true, true, true]);
    }
}
