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
use rune::{El, ImageLimits, Pixels, PixelsWrap, el, raster_rgba_contain};
use tokio::sync::Notify;
use tokio::task::spawn_blocking;

/// The most memory for them, in bytes. Those that nobody drew for the longest time go first. Rune keeps 96 MB for the
/// window, and what is over that would come and go.
const MOST: usize = 64 << 20;
/// The longest side of an image from a file, in pixels. A square one has [`MOST`] bytes.
const SIDE: u32 = 4096;
/// One that did not come, or had to go at once, is asked for again after this at the earliest.
const AGAIN: Duration = Duration::from_secs(10);

/// How far a small image and its original are from each other at most, in the middle of all parts of their [`Sight`], of
/// 255. Two pages of the same program can be nearer, so the nearest one is the original, and not each one within this.
const ALIKE: f32 = 4.0;

struct Kept {
    pixels: Pixels,
    sight: Sight,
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
    /// `sight`: of the image. It takes a while, so it is made before anybody waits for these.
    fn put(&mut self, name: Name, image: Image, sight: Sight) {
        let bytes = image.rgba.len();
        self.uses += 1;
        let used = self.uses;
        let pixels = Pixels::from_rgba(image.width, image.height, image.rgba);
        let kept = Kept {
            pixels,
            sight,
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
                let (name, sight) = (image.name(), Sight::of(&image));
                images().put(name, image, sight);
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
    finds: Finds,
}

/// The larger one of an image that a pane shows.
#[derive(Default)]
enum Finds {
    #[default]
    Nothing,
    /// It is the one of these that looks most like it.
    Asked {
        small: Name,
        among: Vec<Name>,
    },
    Looks,
    /// `None`: it is none of them.
    Found(Option<Name>),
}

enum Next {
    Image(Name),
    Find { small: Name, among: Vec<Name> },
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

    /// Looks which of these is the larger one of an image that the window has. [`Wants::found`] has the answer.
    pub fn find(&self, small: Name, among: Vec<Name>) {
        self.names().finds = Finds::Asked { small, among };
        self.news.notify_one();
    }

    /// Nobody wants to know it any more.
    pub fn stop_finding(&self) {
        self.names().finds = Finds::Nothing;
    }

    /// `None`: nobody knows it yet.
    pub fn found(&self) -> Option<Option<Name>> {
        match self.names().finds {
            Finds::Found(larger) => Some(larger),
            Finds::Nothing | Finds::Asked { .. } | Finds::Looks => None,
        }
    }

    fn next(&self) -> Option<Next> {
        let names = &mut *self.names();
        if let Finds::Asked { small, among } = &mut names.finds {
            let (small, among) = (*small, std::mem::take(among));
            names.finds = Finds::Looks;
            return Some(Next::Find { small, among });
        }
        names.asked.retain(|_, at| at.elapsed() < AGAIN);
        let is_new = |name: &&Name| !names.asked.contains_key(name);
        let next = (names.large.iter().chain(&names.missing))
            .find(is_new)
            .copied()?;
        names.asked.insert(next, Instant::now());
        Some(Next::Image(next))
    }

    /// Gets them, one after the other, until the connection ends. `came`: there is something new to draw.
    pub async fn get(&self, before: &Before, came: impl Fn()) -> Failed {
        loop {
            let Some(next) = self.next() else {
                self.news.notified().await;
                continue;
            };
            let done = match next {
                Next::Image(name) => fetch(before, name).await,
                Next::Find { small, among } => {
                    let found = self.nearest(before, small, among).await;
                    // Also when the connection ended: then the small one stays.
                    let larger = *found.as_ref().unwrap_or(&None);
                    let names = &mut *self.names();
                    if let Finds::Looks = names.finds {
                        names.finds = Finds::Found(larger);
                    }
                    found.map(drop)
                }
            };
            if let Err(e) = done {
                return e;
            }
            came();
        }
    }

    /// The one of these that looks most like this one. Of two that look the same, the first.
    async fn nearest(
        &self,
        before: &Before,
        small: Name,
        among: Vec<Name>,
    ) -> Result<Option<Name>, Failed> {
        let wanted = images().kept.get(&small).map(|one| one.sight.clone());
        let Some(wanted) = wanted else {
            return Ok(None);
        };
        let mut best: Option<(f32, Name, Image, Sight)> = None;
        for name in among {
            // It closed, or somebody wants another one by now.
            if !matches!(self.names().finds, Finds::Looks) {
                return Ok(None);
            }
            if let Some((image, sight)) = read(before, name).await?
                && let Some(distance) = sight.distance(&wanted)
                && best.as_ref().is_none_or(|(least, ..)| distance < *least)
            {
                best = Some((distance, name, image, sight));
            }
        }
        Ok(best.map(|(_, name, image, sight)| {
            images().put(name, image, sight);
            name
        }))
    }
}

/// Gets this image, when no other pane has it by now.
async fn fetch(before: &Before, name: Name) -> Result<(), Failed> {
    if !images().kept.contains_key(&name)
        && let Some((image, sight)) = read(before, name).await?
    {
        images().put(name, image, sight);
    }
    Ok(())
}

/// Keeps an image that is a file. A large one gets smaller here, as it counts as much as all others together.
pub fn keep_file(file: &[u8]) -> Result<Name, String> {
    let limits = ImageLimits::new();
    let read = raster_rgba_contain(file, SIDE, SIDE, limits);
    let (width, height, rgba) = read.map_err(|e| e.to_string())?;
    let image = Image {
        width,
        height,
        rgba,
    };
    let (name, sight) = (image.name(), Sight::of(&image));
    images().put(name, image, sight);
    Ok(name)
}

/// `None`: the program showed others since, or it is broken.
async fn read(before: &Before, name: Name) -> Result<Option<(Image, Sight)>, Failed> {
    let file = match before.image(name.to_string()).await {
        Ok(file) => file.unwrap_or_default(),
        Err(Failed::Refused(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    // A large one takes a while, and other panes have the same thread.
    let reads = spawn_blocking(move || {
        let is_it = |image: &Image| Name::of_file(&file) == name || image.name() == name;
        let image = decoded(&file).filter(is_it)?;
        let sight = Sight::of(&image);
        Some((image, sight))
    });
    Ok(reads.await.ok().flatten())
}

/// A terminal has PNG. The conversation of an agent has JPEG too, which Rune reads.
fn decoded(file: &[u8]) -> Option<Image> {
    if let Ok(image) = Image::from_png(file) {
        return Some(image);
    }
    let limits = ImageLimits::new().with_max_alloc(MOST as u64);
    let (width, height, rgba) = raster_rgba_contain(file, u32::MAX, u32::MAX, limits).ok()?;
    Some(Image {
        width,
        height,
        rgba,
    })
}

/// What an image shows, whatever its size: the middle colour of each part of it, in so many rows and columns.
#[derive(Clone)]
struct Sight(Vec<[f32; 3]>);

impl Sight {
    /// With 16 or 32, two pages where only a word differs are the same.
    const PARTS: usize = 96;

    fn of(image: &Image) -> Sight {
        let (width, height) = (image.width as usize, image.height as usize);
        let (across, down) = (Sight::parts(width), Sight::parts(height));
        let mut parts = vec![[0.0; 3]; Sight::PARTS * Sight::PARTS];
        for (row, pixels) in image.rgba.chunks_exact((width * 4).max(1)).enumerate() {
            let mut middles = [[0.0; 3]; Sight::PARTS];
            for (middle, part) in middles.iter_mut().zip(&across) {
                for (x, share) in part {
                    let pixel = &pixels[x * 4..x * 4 + 4];
                    let share = share * f32::from(pixel[3]) / 255.0;
                    for (sum, colour) in middle.iter_mut().zip(pixel) {
                        *sum += share * f32::from(*colour);
                    }
                }
            }
            let (rows, _) = parts.as_chunks_mut::<{ Sight::PARTS }>();
            for (part, parts) in down.iter().zip(rows) {
                // The rows of a part follow each other.
                let first = part.first().map_or(0, |(y, _)| *y);
                let Some((_, share)) = row.checked_sub(first).and_then(|at| part.get(at)) else {
                    continue;
                };
                for (sum, middle) in parts.iter_mut().zip(&middles) {
                    (sum.iter_mut().zip(middle)).for_each(|(sum, one)| *sum += share * one);
                }
            }
        }
        Sight(parts)
    }

    /// The pixels of each part on a side of this length, with their share in it.
    fn parts(len: usize) -> Vec<Vec<(usize, f32)>> {
        let size = len as f32 / Sight::PARTS as f32;
        let part = |n: usize| {
            let (from, to) = (n as f32 * size, (n + 1) as f32 * size);
            let pixels = from as usize..(to.ceil() as usize).min(len);
            let share = |x: usize| (to.min(x as f32 + 1.0) - from.max(x as f32)).max(0.0) / size;
            pixels.map(|x| (x, share(x))).collect()
        };
        (0..Sight::PARTS).map(part).collect()
    }

    /// The higher, the less they are alike. `None`: they show something else.
    fn distance(&self, other: &Sight) -> Option<f32> {
        let each = || (self.0.iter().flatten()).zip(other.0.iter().flatten());
        let sum: f32 = each().map(|(one, two)| (one - two).abs()).sum();
        let is_like = sum <= ALIKE * (self.0.len() * 3) as f32;
        is_like.then(|| each().map(|(one, two)| (one - two).powi(2)).sum())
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
            images.put(names[usize::from(n)], image(n), Sight(Vec::new()));
        }
        images.uses += 1;
        images.kept.get_mut(&names[0]).unwrap().used = images.uses;
        images.put(names[4], image(4), Sight(Vec::new()));
        let has: Vec<_> = names
            .iter()
            .map(|name| images.kept.contains_key(name))
            .collect();
        assert_eq!(has, [true, false, true, true, true]);
    }

    #[test]
    fn a_small_image_is_nearest_to_its_original_also_when_one_word_differs() {
        // Stripes as of text. A word more is a small box between them.
        let page = |has_more: bool| {
            let (width, height) = (1280, 720);
            let is_ink = |x: usize, y: usize| {
                let is_word = (600..640).contains(&x) && (366..376).contains(&y);
                (y % 20 < 8 && x % 7 < 3 && x % 300 < 210) || (has_more && is_word)
            };
            let pixels = (0..width * height).flat_map(|n| match is_ink(n % width, n / width) {
                true => [220, 220, 220, 255],
                false => [30, 32, 36, 255],
            });
            let rgba = pixels.collect();
            let (width, height) = (width as u32, height as u32);
            Image {
                width,
                height,
                rgba,
            }
        };
        let small = |image: &Image| {
            let (width, height) = (320, 180);
            let middle = |n: usize| {
                let (x, y) = (n / 4 % 320 * 4, n / 4 / 320 * 4);
                let at = |i: usize| ((y + i / 4) * 1280 + x + i % 4) * 4 + n % 4;
                let sum: u32 = (0..16).map(|i| u32::from(image.rgba[at(i)])).sum();
                (sum / 16) as u8
            };
            let rgba = (0..320 * 180 * 4).map(middle).collect();
            Image {
                width,
                height,
                rgba,
            }
        };
        let (one, other) = (page(false), page(true));
        let far = |a: &Image, b: &Image| Sight::of(a).distance(&Sight::of(b));
        for (own, another) in [(&one, &other), (&other, &one)] {
            let small = small(own);
            assert!(far(&small, own).unwrap() < far(&small, another).unwrap());
        }
        // Fewer pixels than parts.
        let plain = |red: u8, side: usize| Image {
            width: side as u32,
            height: side as u32,
            rgba: [red, 0, 0, 255].repeat(side * side),
        };
        assert!(far(&plain(255, 3), &plain(255, 400)).unwrap() < 1.0);
        assert_eq!(far(&plain(255, 3), &plain(200, 400)), None);
    }
}
