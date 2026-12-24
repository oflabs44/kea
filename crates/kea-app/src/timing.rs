//! How long keys and frames take, on the standard output, one a line and in microseconds:
//!
//! - `key <drawn> <shown>`: from the moment Rune got a key to the first frame with another character
//!   in the first cell, where the program of the test (`timing/echo.py`) answers. `drawn`: it was given to the GPU. `shown`: the system says that it was on the
//!   screen, or 0 when it does not say.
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
//! One key must be done before the next comes. Adapted from Kea v1 (`src/timing.rs`, see `NOTICE.md`).

#[cfg(target_os = "macos")]
pub mod press;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Instant;

use rune::{App, FrameOutcome, Tx};

use crate::window::Window;

thread_local! {
    static PRESSED: Cell<Option<Instant>> = const { Cell::new(None) };
    /// The key events that Rune gave to the window.
    static GOT: Cell<u32> = const { Cell::new(0) };
    /// The `drawn` of each key, in microseconds.
    static TIMES: RefCell<Vec<u128>> = const { RefCell::new(Vec::new()) };
    static LAST_FRAME: Cell<Option<(u64, Instant)>> = const { Cell::new(None) };
    static ANSWER: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Keys whose frame was drawn and is not on the screen yet.
    static DRAWN: RefCell<HashMap<u64, (Instant, Instant)>> = RefCell::default();
}

pub fn pressed(tx: &Tx) {
    GOT.set(GOT.get() + 1);
    PRESSED.set(Some(tx.input_time().unwrap_or_else(Instant::now)));
}

pub fn watch(app: App<Window>) -> App<Window> {
    #[cfg(target_os = "macos")]
    press::start(app.handle());
    let start = Instant::now();
    app.on_frame_encoded(move |frame| {
        if frame.outcome() == FrameOutcome::Drawn {
            LAST_FRAME.set(Some((frame.seq(), frame.at())));
            println!("frame {}", (frame.at() - start).as_micros());
        }
    })
    .on_frame_drawn(|runtime| {
        let answer = runtime.state.first();
        if ANSWER.replace(answer.clone()) != answer
            && let (Some(pressed), Some((frame, at))) = (PRESSED.take(), LAST_FRAME.get())
        {
            DRAWN.with_borrow_mut(|drawn| drawn.insert(frame, (pressed, at)));
        }
    })
    .on_frame_presented(|frame| {
        if let Some((pressed, drawn)) = DRAWN.with_borrow_mut(|d| d.remove(&frame.seq())) {
            let shown = frame
                .presented_at()
                .map_or(0, |at| (at - pressed).as_micros());
            let drawn = (drawn - pressed).as_micros();
            println!("key {drawn} {shown}");
            TIMES.with_borrow_mut(|times| times.push(drawn));
        }
    })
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
    Ok(())
}
