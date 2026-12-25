//! Where the time of each frame goes, one line for each that was drawn. All times are in microseconds.
//!
//! `parts <time> <since the last one> <why now> <how> <name>=<value>...`. The time is that of `frame`. `why now` is
//! Rune's word: `tick` is a moment of the screen, `urgent_now` and `rested_now` are frames that did not wait for one.
//! `how` is Rune's word for what it had to do again. The values are sums since the last frame:
//!
//! - `tries`: how often the window began a frame. `woken`: how often output of a server woke it.
//! - `acquire`: the wait for a free picture. `runtime`: all of the work of the window, which has these in it: `poll`
//!   (events, and what came from Neovim), `view` (the tree), `layout`, `text` (shaping), `paint`.
//! - `encode`, `submit`, `present`: giving it to the GPU and to the screen.
//! - `pictures`: those of Neovim that were taken. `made`: the rows that were read anew. `shaped`: those that were drawn
//!   anew.
//!
//! `nothing <time> <why>`: a try that drew nothing: what it would draw is on the screen already (`unchanged`), or there
//! was no free picture for it (`no_picture`).
//!
//! `skip <time> <why>`: Rune left out a moment of the screen. `drain` is one that it leaves out on purpose, because
//! too many pictures wait for the screen.
//!
//! `timing/late.py <output>` compares the late frames with the others.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use rune::{App, FrameGate, FrameObservation, FrameOutcome, FrameSkip, FrameStage, StageBoundary};

use super::START;
use crate::window::Window;

/// What the window counts.
#[derive(Clone, Copy)]
pub enum Count {
    Pictures,
    Made,
    Shaped,
}

const COUNTS: [&str; 3] = ["pictures", "made", "shaped"];

const STAGES: [(FrameStage, &str); 11] = [
    (FrameStage::Redraw, "redraw"),
    (FrameStage::Acquire, "acquire"),
    (FrameStage::Runtime, "runtime"),
    (FrameStage::Poll, "poll"),
    (FrameStage::View, "view"),
    (FrameStage::Layout, "layout"),
    (FrameStage::Text, "text"),
    (FrameStage::Paint, "paint"),
    (FrameStage::Encode, "encode"),
    (FrameStage::Submit, "submit"),
    (FrameStage::Present, "present"),
];

/// Since the last frame that was drawn.
#[derive(Default)]
struct Parts {
    drawn: Option<Instant>,
    tries: u32,
    began: [Option<Instant>; STAGES.len()],
    took: [Duration; STAGES.len()],
    counts: [u32; COUNTS.len()],
}

thread_local! {
    static PARTS: RefCell<Parts> = RefCell::default();
}

/// The thread of the connection counts them.
static WOKEN: AtomicU32 = AtomicU32::new(0);

pub fn count(what: Count) {
    PARTS.with_borrow_mut(|parts| parts.counts[what as usize] += 1);
}

pub fn woken() {
    WOKEN.fetch_add(1, Ordering::Relaxed);
}

pub fn watch(app: App<Window>) -> App<Window> {
    app.on_frame_observation_when(FrameGate::new(true), |saw| match saw {
        FrameObservation::Stage(event) => PARTS.with_borrow_mut(|parts| {
            let Some(at) = STAGES.iter().position(|(stage, _)| *stage == event.stage()) else {
                return;
            };
            match event.boundary() {
                StageBoundary::Begin => {
                    parts.tries += u32::from(event.stage() == FrameStage::Redraw);
                    parts.began[at] = Some(event.at());
                }
                StageBoundary::End => {
                    if let Some(began) = parts.began[at].take() {
                        parts.took[at] += event.at() - began;
                    }
                }
            }
        }),
        FrameObservation::GateSkip(why) => {
            println!("skip {} {}", START.elapsed().as_micros(), why.as_str());
        }
        FrameObservation::Encoded(frame) if frame.outcome() == FrameOutcome::Drawn => {
            let parts = PARTS.take();
            PARTS.with_borrow_mut(|next| next.drawn = Some(frame.at()));
            let since = parts
                .drawn
                .map_or(Duration::ZERO, |before| frame.at() - before);
            let mut line = format!(
                "parts {} {} {} {} tries={} woken={}",
                frame.at().saturating_duration_since(*START).as_micros(),
                since.as_micros(),
                frame.pacing_code().as_str(),
                frame.exec_path().as_str(),
                parts.tries,
                WOKEN.swap(0, Ordering::Relaxed),
            );
            for ((_, name), took) in STAGES.iter().zip(parts.took) {
                line += &format!(" {name}={}", took.as_micros());
            }
            for (name, count) in COUNTS.iter().zip(parts.counts) {
                line += &format!(" {name}={count}");
            }
            println!("{line}");
        }
        FrameObservation::Encoded(frame) => {
            let at = frame.at().saturating_duration_since(*START).as_micros();
            let why = match frame.skipped() {
                None => "unchanged",
                Some(FrameSkip::Timeout) => "no_picture",
                Some(FrameSkip::Covered) => "covered",
                Some(FrameSkip::Surface) => "surface",
                Some(_) => "other",
            };
            println!("nothing {at} {why}");
        }
        _ => {}
    })
}
