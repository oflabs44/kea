//! How long keys and frames take, on the standard output, one a line and in microseconds:
//!
//! - `key <drawn> <shown> <came>`: from the moment Rune got a key to the first frame with another character
//!   in the first cell, where the program of the test (`timing/echo.py`) answers. `drawn`: it was given to the GPU. `shown`: the system says that it was on the
//!   screen, or 0 when it does not say. `came`: the first output after the key was here. In a quiet pane, that is
//!   the answer.
//! - `frame <time>`: a frame was drawn, that long after the start.
//! - `place <time> <points>`: the text of the active pane was drawn at another place, by the wheel or the trackpad.
//!   In points from where it was at the start, down is more.
//! - `gap <start> <length> ...`: in the first seconds, no frame was drawn for that long. Then the longest
//!   wait for a drawable, the longest try to draw, and the tries that drew nothing with Rune's reason.
//!   Short waits and no such try: nothing asked for a frame.
//! - `size <time> <width> <height>`: the first frame of a new size, that long after the start.
//!
//! What the wheel and the trackpad do has lines of its own ([`wheel`]). `--press wheel:<output> <pane>` does it again,
//! and `timing/even.py <output>` says how evenly the text moved.
//!
//! Where the time of each frame goes has lines of its own too ([`parts`]), for `timing/late.py <output>`.
//!
//! To measure: `kea tab new <project> -- python3 crates/kea-app/timing/echo.py`, with `flood` after it
//! for a program that also writes a lot. Then run `cargo run --release -p kea-app --features timing --
//! <pane>`, and type. `timing/attach.py kea attach <pane>` does the same with the command line.
//!
//! `timing/pairs.py <machine>` compares a pane of another machine with plain SSH, typed at the same moment.
//!
//! The app can press the keys itself (`timing/press.rs`). `--press "ctrl+b v t" [<pane>]` presses this
//! sequence, and the window stays open. On a Mac, there are three more, and then it quits: `--press delay
//! <pane>` prints the times of 200 letters, and `--press keys <pane>` presses a fixed list, for a pane
//! with `echo.py keys`. `--press pairs <pane>` is for `pairs.py`. On Linux, `wtype` presses them from outside.
//!
//! One key must be done before the next comes. Adapted from Kea v1 (`src/timing.rs`, see `NOTICE.md`).

pub mod parts;
pub mod press;
pub mod wheel;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rune::{App, FrameOutcome, FrameStage, StageBoundary, Tx};

use crate::window::Window;

/// How long after the start a gap counts, and how long it is at least.
const FIRST: Duration = Duration::from_secs(5);
const GAP: Duration = Duration::from_millis(200);

/// What happened since the last frame that was drawn.
#[derive(Default)]
struct Since {
    /// When that was, and the size of the window.
    drawn: Option<(Instant, (f32, f32))>,
    acquire: Longest,
    redraw: Longest,
    skipped: Vec<&'static str>,
}

/// Of one step of Rune.
#[derive(Default)]
struct Longest {
    began: Option<Instant>,
    took: Duration,
}

impl Longest {
    fn step(&mut self, boundary: StageBoundary, at: Instant) {
        match boundary {
            StageBoundary::Begin => self.began = Some(at),
            StageBoundary::End => {
                let took = self.began.take().map_or(Duration::ZERO, |began| at - began);
                self.took = self.took.max(took);
            }
        }
    }
}

/// When a key was made, its answer came, and its frame was drawn.
type Drawn = (Instant, Option<Instant>, Instant);

thread_local! {
    static SINCE: RefCell<Since> = RefCell::default();
    /// From when a key event was made to when it came to the window, in microseconds.
    static CAME: RefCell<Vec<u128>> = const { RefCell::new(Vec::new()) };
    static PRESSED: Cell<Option<Instant>> = const { Cell::new(None) };
    /// The key events that Rune gave to the window.
    static GOT: Cell<u32> = const { Cell::new(0) };
    /// The `drawn` of each key, in microseconds.
    static TIMES: RefCell<Vec<u128>> = const { RefCell::new(Vec::new()) };
    static PLACE: Cell<f64> = const { Cell::new(0.0) };
    static LAST_FRAME: Cell<Option<(u64, Instant)>> = const { Cell::new(None) };
    static ANSWER: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The frames that were drawn for a key and are not on the screen yet.
    static DRAWN: RefCell<HashMap<u64, Drawn>> = RefCell::default();
}

/// From here on, the times of the output count.
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// The first output after the last key. The thread of the connection writes it.
static CAME_BACK: Mutex<Option<Instant>> = Mutex::new(None);

/// Output of a pane is here.
pub fn came() {
    let mut came = CAME_BACK.lock().unwrap_or_else(PoisonError::into_inner);
    came.get_or_insert_with(Instant::now);
    drop(came);
    wheel::arrived();
}

pub fn pressed(tx: &Tx) {
    GOT.set(GOT.get() + 1);
    *CAME_BACK.lock().unwrap_or_else(PoisonError::into_inner) = None;
    PRESSED.set(Some(tx.input_time().unwrap_or_else(Instant::now)));
}

pub fn watch(app: App<Window>) -> App<Window> {
    press::start(app.handle());
    let start = *START;
    parts::watch(app)
        .on_frame_stage(|event| {
            SINCE.with_borrow_mut(|since| match event.stage() {
                FrameStage::Acquire => since.acquire.step(event.boundary(), event.at()),
                FrameStage::Redraw => since.redraw.step(event.boundary(), event.at()),
                _ => {}
            });
        })
        .on_window_key(|key| {
            if let (true, Some(made)) = (key.pressed(), key.input_time()) {
                let came = key.at().saturating_duration_since(made).as_micros();
                CAME.with_borrow_mut(|all| all.push(came));
            }
        })
        .on_frame_encoded(move |frame| match frame.outcome() {
            FrameOutcome::Drawn => {
                LAST_FRAME.set(Some((frame.seq(), frame.at())));
                println!("frame {}", (frame.at() - start).as_micros());
            }
            FrameOutcome::Skipped => SINCE.with_borrow_mut(|since| {
                since.skipped.push(frame.exec_path().as_str());
            }),
            _ => {}
        })
        // Rune has room for one of these, so it does what the window does without this feature too.
        .on_frame_drawn(move |runtime| {
            crate::glide::drawn();
            if let Some((_, at)) = LAST_FRAME.get() {
                drawn(start, at, runtime.window_viewport());
            }
            if let (Some(place), Some((_, at))) = (runtime.state.place(), LAST_FRAME.get())
                && PLACE.replace(place) != place
            {
                println!("place {} {place:.2}", (at - start).as_micros());
            }
            let answer = runtime.state.first();
            if ANSWER.replace(answer.clone()) != answer
                && let (Some(pressed), Some((frame, at))) = (PRESSED.take(), LAST_FRAME.get())
            {
                let came = *CAME_BACK.lock().unwrap_or_else(PoisonError::into_inner);
                DRAWN.with_borrow_mut(|drawn| drawn.insert(frame, (pressed, came, at)));
            }
        })
        .on_frame_presented(|frame| {
            if let Some((pressed, came, drawn)) = DRAWN.with_borrow_mut(|d| d.remove(&frame.seq()))
            {
                let shown = frame
                    .presented_at()
                    .map_or(0, |at| (at - pressed).as_micros());
                let drawn = (drawn - pressed).as_micros();
                let came = came.map_or(0, |came| {
                    came.saturating_duration_since(pressed).as_micros()
                });
                println!("key {drawn} {shown} {came}");
                TIMES.with_borrow_mut(|times| times.push(drawn));
            }
        })
}

/// A frame was drawn. Prints the time without one before it, if that was long, and a new size.
fn drawn(start: Instant, now: Instant, size: (f32, f32)) {
    let since = SINCE.replace(Since {
        drawn: Some((now, size)),
        ..Since::default()
    });
    let Some((before, was)) = since.drawn else {
        return;
    };
    if before - start < FIRST && now - before >= GAP {
        println!(
            "gap {} {}: drawable {}, draw {}, skipped {:?}",
            (before - start).as_micros(),
            (now - before).as_micros(),
            since.acquire.took.as_micros(),
            since.redraw.took.as_micros(),
            since.skipped,
        );
    }
    if size != was {
        let at = (now - start).as_micros();
        println!("size {at} {} {}", size.0, size.1);
    }
}

/// The times of a run that sent so many keys.
#[cfg(target_os = "macos")]
fn summary(sent: u32) -> Result<(), String> {
    let mut times = TIMES.take();
    times.sort_unstable();
    let (got, drawn) = (GOT.get(), times.len());
    let Some(max) = times.last() else {
        return Err(format!(
            "{sent} keys sent, {got} came to the window, and no answer was drawn. Does the pane run timing/echo.py?"
        ));
    };
    let (median, p95) = (times[drawn / 2], times[drawn * 95 / 100]);
    println!("{sent} keys sent, {got} came to the window, {drawn} answers drawn");
    println!("key to frame, in microseconds: median {median}, p95 {p95}, max {max}");
    let mut came = CAME.take();
    came.sort_unstable();
    if let Some(max) = came.last() {
        let (median, p95) = (came[came.len() / 2], came[came.len() * 95 / 100]);
        println!("key made to window, in microseconds: median {median}, p95 {p95}, max {max}");
    }
    Ok(())
}
