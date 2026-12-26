//! The pictures of a view. The server has the files, and sends one when the view first shows it.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use rune::{Image, ImageCache, ImageLimits};
use serde_json::Value;

use crate::link::{Answer, Ended, Wake, clean};

/// Of one picture. That is 16 MB in the memory.
const MOST_PIXELS: u64 = 4 << 20;
/// Of all pictures of a view, in the memory, in bytes.
const MOST_MEMORY: usize = 128 << 20;
const MOST: usize = 100;

pub type Pictures = BTreeMap<String, Picture>;

/// `Waits` becomes `Reads`, and that `There`. Each can become `Not`.
pub enum Picture {
    Waits(Answer),
    Reads(Image),
    There(Image),
    /// And why.
    Not(String),
}

/// The one to ask the server for. One at a time, so that the limit of memory holds.
pub fn next<'a>(pictures: &Pictures, shown: &[&'a str]) -> Option<&'a str> {
    let comes = |one: &Picture| matches!(one, Picture::Waits(_) | Picture::Reads(_));
    if pictures.len() >= MOST || pictures.values().any(comes) {
        return None;
    }
    let mut shown = shown.iter();
    shown.find(|name| !pictures.contains_key(**name)).copied()
}

/// Takes what came. Whether there is something to draw.
pub fn take(pictures: &mut Pictures, wake: &Wake) -> bool {
    let is_there = |one: &Picture| match one {
        Picture::There(image) => image.decoded_bytes(),
        _ => 0,
    };
    let has: usize = pictures.values().map(is_there).sum();
    let mut is_new = false;
    for picture in pictures.values_mut() {
        let next = match picture {
            Picture::Waits(answer) => match answer.take() {
                None => continue,
                Some(Ended::Did(result)) => read(result.get("picture"), wake),
                Some(Ended::Refused(why)) => Picture::Not(clean(&why.why)),
                Some(Ended::Lost) => Picture::Not("the connection ended".to_owned()),
            },
            Picture::Reads(image) => match (image.error(), image.is_ready()) {
                (Some(_), _) => {
                    Picture::Not("it is broken, or has more than 4 million pixels".to_owned())
                }
                (None, false) => continue,
                (None, true) if has + image.decoded_bytes() > MOST_MEMORY => {
                    Picture::Not("the pictures of this view need too much memory".to_owned())
                }
                (None, true) => Picture::There(image.clone()),
            },
            Picture::There(_) | Picture::Not(_) => continue,
        };
        *picture = next;
        is_new = true;
    }
    is_new
}

pub(super) fn read(sent: Option<&Value>, wake: &Wake) -> Picture {
    let sent = sent.and_then(Value::as_str);
    let Some(bytes) = sent.and_then(|sent| BASE64_STANDARD.decode(sent).ok()) else {
        return Picture::Not("this needs a newer Kea".to_owned());
    };
    // One that moves would cost something all the time.
    let limits = ImageLimits::new()
        .with_max_pixels(MOST_PIXELS)
        .with_first_frame_only(true);
    Picture::Reads(ImageCache::new(wake.clone()).load_with_limits(bytes, limits))
}
