//! What a hand does on the trackpad, written down and done again.
//!
//! Each run writes a line for each event over a pane: `wheel <time> <points> <phase> <by>`. The time is in
//! microseconds, the points are down when below 0, as Rune gives them, the phase is `Began`, `Moved`, or `Ended`, and
//! `by` is `finger` or `momentum`. `--press wheel:<file> <pane>` does them again over the active pane, each at its
//! time. It takes the output of a run as it is, and skips the other lines and an event of a wheel with notches.

use std::thread;
use std::time::{Duration, Instant};

use rune::{AppHandle, GesturePhase, WheelEvent};

use super::press::fail;
use crate::window::Window;

/// An event, and how long after the first one it came.
pub type Event = (Duration, WheelEvent);

/// So long after the last event, the text rests.
const RESTS: Duration = Duration::from_secs(1);

pub fn heard(event: &WheelEvent, now: f64) {
    if event.precise {
        let time = event.time.unwrap_or(now) * 1e6;
        let by = if event.momentum { "momentum" } else { "finger" };
        println!("wheel {time:.0} {} {:?} {by}", event.dy, event.phase);
    }
}

pub fn read(text: &str) -> Result<Vec<Event>, String> {
    let mut events: Vec<Event> = Vec::new();
    let mut first = None;
    for line in text.lines().filter(|line| line.starts_with("wheel ")) {
        let words: Vec<_> = line.split(' ').collect();
        let event = match words[..] {
            [_, time, points, phase, by] => (|| {
                let (time, mut event): (f64, _) = (time.parse().ok()?, WheelEvent::default());
                event.dy = points.parse().ok()?;
                event.phase = match phase {
                    "Began" => GesturePhase::Began,
                    "Moved" => GesturePhase::Moved,
                    "Ended" => GesturePhase::Ended,
                    _ => return None,
                };
                event.precise = true;
                event.momentum = match by {
                    "finger" => false,
                    "momentum" => true,
                    _ => return None,
                };
                let after = (time - *first.get_or_insert(time)) / 1e6;
                Some((Duration::try_from_secs_f64(after).ok()?, event))
            })(),
            _ => None,
        };
        events.push(event.ok_or_else(|| format!("this is no event: '{line}'"))?);
    }
    match events.is_empty() {
        true => Err("there is no line 'wheel …' in it".to_owned()),
        false => Ok(events),
    }
}

/// Does all of it, and waits until the text rests.
pub fn replay(app: &AppHandle<Window>, events: &[Event]) {
    let start = Instant::now();
    for &(after, event) in events {
        thread::sleep((start + after).saturating_duration_since(Instant::now()));
        app.update_if(move |s, tx| s.replay(event, start + after, tx));
    }
    thread::sleep(RESTS);
    println!("wheel ends");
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
            "frame 12\nwheel 5000000 0 Began finger\nplace 7 1.5\nwheel 5008250 -7.5 Moved momentum\n",
        );
        let events = events.unwrap();
        let (after, event) = events[1];
        assert_eq!((events.len(), after), (2, Duration::from_micros(8250)));
        assert_eq!((event.dy, event.phase), (-7.5, GesturePhase::Moved));
        assert!(event.momentum && event.precise);
        for wrong in [
            "",
            "wheel 1 2 Moved",
            "wheel 1 x Moved finger",
            "wheel 1 2 Went finger",
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }
}
