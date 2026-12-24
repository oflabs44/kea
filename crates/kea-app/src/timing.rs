//! How long keys and frames take, on the standard output, one a line and in microseconds:
//!
//! - `key <drawn> <shown> <read> <begun> <frames> <tick or now>`: from the moment Rune got a key to the
//!   first frame with another character in the first cell, where the program of the test
//!   (`timing/echo.py`) answers. A time that nobody knows is 0.
//!   `drawn`: it was given to the GPU. `shown`: the system says that it was on the screen.
//!   `read`: output woke the window, before that frame. `begun`: Rune had a drawable and began the
//!   frame. `frames`: those drawn since the key, with this one. `tick`: it waited for a refresh.
//! - `frame <time>`: a frame was drawn, that long after the start.
//!
//! To measure: `kea tab new <project> -- python3 crates/kea-app/timing/echo.py`, with `flood` after it
//! for a program that also writes a lot. Then run `cargo run --release -p kea-app --features timing --
//! <pane>`, and type. `timing/attach.py kea attach <pane>` does the same with the command line.
//!
//! On a Mac, the app can press the keys itself, and then it quits (`timing/press.rs`): `--press delay
//! <pane>` prints the times of 200 letters, and `--press keys <pane>` presses a fixed list, for a pane
//! with `echo.py keys`. On Linux, `wtype` presses them from outside.
//!
//! Variants, from the environment, and each is off when not set: `KEA_TIMING_HOLD=<ms>`,
//! `KEA_TIMING_WAKE=paced`, `KEA_TIMING_FRAMES=1` (see the functions), and `RUNE_PRESENT_MODE=immediate`
//! of Rune itself, which does not wait for the refresh.
//!
//! One key must be done before the next comes. Adapted from Kea v1 (`src/timing.rs`, see `NOTICE.md`).

#[cfg(target_os = "macos")]
pub mod press;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use rune::{App, AppHandle, FrameOutcome, Tx};

use crate::window::Window;

thread_local! {
    /// The key that has no answer yet.
    static KEY: RefCell<Option<Key>> = const { RefCell::new(None) };
    /// The key events that Rune gave to the window.
    static GOT: Cell<u32> = const { Cell::new(0) };
    static TIMES: RefCell<Vec<Times>> = const { RefCell::new(Vec::new()) };
    static LAST_FRAME: Cell<Option<Frame>> = const { Cell::new(None) };
    static ANSWER: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Keys whose frame was drawn and is not on the screen yet.
    static DRAWN: RefCell<HashMap<u64, (Key, Frame)>> = RefCell::default();
}

struct Key {
    pressed: Instant,
    /// Output came after it.
    read: Option<Instant>,
    frames: u32,
}

#[derive(Clone, Copy)]
struct Frame {
    seq: u64,
    begun: Option<Instant>,
    drawn: Instant,
    /// It waited for a refresh.
    is_tick: bool,
}

/// Of one key, in microseconds, as the line `key` has them.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct Times {
    drawn: u128,
    shown: u128,
    read: u128,
    begun: u128,
    frames: u32,
    is_tick: bool,
}

fn option(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Asks for a frame, as output came. `KEA_TIMING_WAKE=paced`: not for one before the next refresh.
pub fn wake(app: &AppHandle<Window>) {
    static PACED: LazyLock<bool> =
        LazyLock::new(|| option("KEA_TIMING_WAKE").as_deref() == Some("paced"));
    let read = Instant::now();
    let note = move |_: &mut Window, _: &mut Tx| {
        KEY.with_borrow_mut(|key| {
            if let Some(key) = key {
                key.read.get_or_insert(read);
            }
        });
    };
    match *PACED {
        true => app.update(note),
        false => app.update_urgent(note),
    }
}

/// `KEA_TIMING_HOLD=<ms>`: how long a frame waits for the answer to a key, and 0 for not at all.
pub fn hold() -> Option<Duration> {
    static HOLD: LazyLock<Option<Duration>> = LazyLock::new(|| {
        Some(Duration::from_millis(
            option("KEA_TIMING_HOLD")?.parse().ok()?,
        ))
    });
    *HOLD
}

pub fn pressed(tx: &Tx) {
    GOT.set(GOT.get() + 1);
    KEY.set(Some(Key {
        pressed: tx.input_time().unwrap_or_else(Instant::now),
        read: None,
        frames: 0,
    }));
}

pub fn watch(app: App<Window>) -> App<Window> {
    #[cfg(target_os = "macos")]
    press::start(app.handle());
    // How many frames can wait for the screen: Rune's own is 2, and 1 leaves two drawables on a Mac.
    let app = match option("KEA_TIMING_FRAMES").and_then(|n| n.parse().ok()) {
        Some(frames) => app.frame_latency(frames),
        None => app,
    };
    let start = Instant::now();
    app.on_frame_encoded(move |frame| {
        if frame.outcome() == FrameOutcome::Drawn {
            LAST_FRAME.set(Some(Frame {
                seq: frame.seq(),
                begun: frame.started(),
                drawn: frame.at(),
                is_tick: frame.presents_at().is_some(),
            }));
            KEY.with_borrow_mut(|key| key.iter_mut().for_each(|key| key.frames += 1));
            println!("frame {}", (frame.at() - start).as_micros());
        }
    })
    .on_frame_drawn(|runtime| {
        let answer = runtime.state.first();
        if ANSWER.replace(answer.clone()) != answer
            && let (Some(key), Some(frame)) = (KEY.take(), LAST_FRAME.get())
        {
            DRAWN.with_borrow_mut(|drawn| drawn.insert(frame.seq, (key, frame)));
        }
    })
    .on_frame_presented(|shown| {
        if let Some((key, frame)) = DRAWN.with_borrow_mut(|d| d.remove(&shown.seq())) {
            let since = |at: Option<Instant>| at.map_or(0, |at| (at - key.pressed).as_micros());
            let times = Times {
                drawn: since(Some(frame.drawn)),
                shown: since(shown.presented_at()),
                read: since(key.read),
                begun: since(frame.begun),
                frames: key.frames,
                is_tick: frame.is_tick,
            };
            println!(
                "key {} {} {} {} {} {}",
                times.drawn,
                times.shown,
                times.read,
                times.begun,
                times.frames,
                if times.is_tick { "tick" } else { "now" }
            );
            TIMES.with_borrow_mut(|all| all.push(times));
        }
    })
}

/// The times of a run that sent so many keys.
#[cfg(target_os = "macos")]
fn summary(sent: u32) -> Result<(), String> {
    let times = TIMES.take();
    let (got, drawn) = (GOT.get(), times.len());
    if drawn == 0 {
        return Err(format!(
            "{sent} keys sent, {got} came to the window, and no answer was drawn. Does the pane run timing/echo.py?"
        ));
    }
    let count = |is: fn(&Times) -> bool| times.iter().filter(|t| is(t)).count();
    println!(
        "answers: {} in a frame that waited for a refresh, {} after a frame without them, {} that did not wake the window",
        count(|t| t.is_tick),
        count(|t| t.frames > 1),
        count(|t| t.read == 0),
    );
    let line = |name: &str, of: fn(&Times) -> u128| {
        // 0 is a time that nobody knows.
        let mut all: Vec<_> = times.iter().map(of).filter(|time| *time > 0).collect();
        all.sort_unstable();
        if let Some(max) = all.last() {
            let (median, p95) = (all[all.len() / 2], all[all.len() * 95 / 100]);
            println!("key to {name}, in microseconds: median {median}, p95 {p95}, max {max}");
        }
    };
    line("output", |t| t.read);
    line("frame begun", |t| t.begun);
    line("screen", |t| t.shown);
    println!("{sent} keys sent, {got} came to the window, {drawn} answers drawn");
    line("frame", |t| t.drawn);
    Ok(())
}
