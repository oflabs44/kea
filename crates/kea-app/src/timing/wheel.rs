//! What a hand does on the wheel or the trackpad, written down and done again.
//!
//! A run writes these lines. All times are in microseconds from the start, as those of `frame` and `place`:
//!
//! - `wheel <time> <dx> <dy> <kind> <phase> <by>`: an event over a pane. The time is that of the event itself, on
//!   Linux when it came to the window. The points are as Rune gives them: `dy` below 0 goes down. The kind is
//!   `precise`, or `notch:<count>` for a wheel. The phase is `Began`, `Moved`, or `Ended`, of the fingers or of the
//!   momentum, which is what `by` says: `finger` or `momentum`.
//! - `asked <time> <rows>`: Neovim was asked for the next rows, below 0 for those before.
//! - `came <time> <taken> <rows>`: when output with scrolled rows came to the window, and when a frame took it.
//!
//! `--press wheel:<file> <pane>` does the events of such a file again over the active pane, each at its time. It takes
//! the output of a run as it is, and skips the other lines.

use std::cell::Cell;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rune::{AppHandle, GesturePhase, WheelEvent};

use super::START;
use super::press::fail;
use crate::window::Window;

/// An event, and how long after the first one it came.
pub type Event = (Duration, WheelEvent);

/// So long after the last event, the text rests. And so long after its start, the window draws as always.
const RESTS: Duration = Duration::from_secs(1);

/// The events of a file that the next frame takes, with their times.
static WAITING: Mutex<Vec<(WheelEvent, Instant)>> = Mutex::new(Vec::new());
/// When the first output came that no frame took yet.
static ARRIVED: Mutex<Option<Instant>> = Mutex::new(None);

thread_local! {
    /// The time of the event that is done again.
    static AGAIN: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Where the clock of the window began, in seconds after [`START`].
    static BEGAN: Cell<f64> = const { Cell::new(f64::INFINITY) };
}

fn since(moment: Instant) -> u128 {
    moment.saturating_duration_since(*START).as_micros()
}

/// `made`: when the hand did it, as the system says.
pub fn heard(event: &WheelEvent, made: Option<Instant>) {
    let time = since(AGAIN.get().or(made).unwrap_or_else(Instant::now));
    let kind = match event.ticks.filter(|_| !event.precise) {
        Some(ticks) => format!("notch:{ticks}"),
        None => "precise".to_owned(),
    };
    let by = if event.momentum { "momentum" } else { "finger" };
    let WheelEvent { dx, dy, phase, .. } = event;
    println!("wheel {time} {dx} {dy} {kind} {phase:?} {by}");
}

pub fn asked(rows: i64) {
    if rows != 0 {
        println!("asked {} {rows}", since(Instant::now()));
    }
}

/// Output of a pane is here.
pub fn arrived() {
    let mut arrived = ARRIVED.lock().unwrap_or_else(PoisonError::into_inner);
    arrived.get_or_insert_with(Instant::now);
}

/// A frame took the picture, where the text went by so many rows.
pub fn came(rows: i64) {
    let arrived = ARRIVED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let now = Instant::now();
    if rows != 0 {
        println!(
            "came {} {} {rows}",
            since(arrived.unwrap_or(now)),
            since(now)
        );
    }
}

fn event(line: &str) -> Option<(f64, WheelEvent)> {
    let words: Vec<_> = line.split(' ').collect();
    let [_, time, dx, dy, kind, phase, by] = words[..] else {
        return None;
    };
    let mut event = WheelEvent::new(dx.parse().ok()?, dy.parse().ok()?);
    match kind.strip_prefix("notch:") {
        Some(ticks) => event.ticks = Some(ticks.parse().ok()?),
        None => event.precise = kind == "precise",
    }
    event.phase = match phase {
        "Began" => GesturePhase::Began,
        "Moved" => GesturePhase::Moved,
        "Ended" => GesturePhase::Ended,
        _ => return None,
    };
    event.momentum = match by {
        "finger" => false,
        "momentum" => true,
        _ => return None,
    };
    let is_known = event.precise || event.ticks.is_some();
    is_known.then_some((time.parse().ok()?, event))
}

pub fn read(text: &str) -> Result<Vec<Event>, String> {
    let mut events: Vec<Event> = Vec::new();
    let mut first = None;
    let lines = text.lines().filter(|line| line.starts_with("wheel "));
    for line in lines.filter(|line| *line != ENDS) {
        let read = event(line).and_then(|(time, event)| {
            let after = (time - *first.get_or_insert(time)) / 1e6;
            Some((Duration::try_from_secs_f64(after).ok()?, event))
        });
        events.push(read.ok_or_else(|| format!("this is no event: '{line}'"))?);
    }
    match events.is_empty() {
        true => Err("there is no line 'wheel …' in it".to_owned()),
        false => Ok(events),
    }
}

/// The last line of a run that did a file again.
const ENDS: &str = "wheel ends";

/// Does all of it, and waits until the text rests.
pub fn replay(app: &AppHandle<Window>, events: &[Event]) {
    // The first frames of a window take longer. And each time that the window has nothing to do, it finds out better
    // where its clock began.
    for _ in 0..50 {
        thread::sleep(RESTS / 50);
        app.wake();
    }
    let start = Instant::now();
    for &(after, event) in events {
        let time = start + after;
        thread::sleep(time.saturating_duration_since(Instant::now()));
        let mut waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.push((event, time));
        drop(waiting);
        app.wake();
    }
    thread::sleep(RESTS);
    println!("{ENDS}");
}

/// Does what waits, each with its time on the clock of the window, which is at `now`.
pub fn waiting(now: f64, mut does: impl FnMut(WheelEvent, f64)) {
    // The clock was read a little before this. The least of all frames is nearest to where it began.
    let began = START.elapsed().as_secs_f64() - now;
    let began = BEGAN.get().min(began);
    BEGAN.set(began);
    let waiting = std::mem::take(&mut *WAITING.lock().unwrap_or_else(PoisonError::into_inner));
    for (event, time) in waiting {
        AGAIN.set(Some(time));
        does(event, (time - *START).as_secs_f64() - began);
        AGAIN.set(None);
    }
}

pub fn open(file: &str) -> Vec<Event> {
    let text = std::fs::read_to_string(file).map_err(|why| why.to_string());
    (text.and_then(|text| read(&text))).unwrap_or_else(|why| fail(&format!("{file}: {why}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_reads_the_output_of_a_run() {
        let events = read(
            "frame 12\nwheel 5000000 0 0 precise Began finger\nplace 7 1.5\n\
             wheel 5008250 1 -7.5 precise Moved momentum\nwheel 5010000 0 -60 notch:-1 Moved finger\nwheel ends\n",
        );
        let events = events.unwrap();
        let (after, event) = events[1];
        assert_eq!((events.len(), after), (3, Duration::from_micros(8250)));
        assert_eq!((event.dy, event.phase), (-7.5, GesturePhase::Moved));
        assert!(event.momentum && event.precise);
        assert_eq!(
            (events[2].1.ticks, events[2].1.precise),
            (Some(-1.0), false)
        );
        for wrong in [
            "",
            "wheel 1 0 2 precise Moved",
            "wheel 1 0 x precise Moved finger",
            "wheel 1 0 2 coarse Moved finger",
            "wheel 1 0 2 precise Went finger",
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }
}
