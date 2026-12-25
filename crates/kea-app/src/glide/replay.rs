//! A replay of a gesture as a trackpad makes it: events at uneven times, frames that are not in step with them, and
//! a Neovim that answers when it is ready. And the measure for what one sees: is the text moving evenly?

use super::tests::{H, Text};
use super::*;

/// Numbers that look random, and are the same in each run.
struct Dice(u64);

impl Dice {
    fn between(&mut self, from: f64, to: f64) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        from + (to - from) * (self.0 % 10_000) as f64 / 10_000.0
    }
}

/// The time, in seconds, the points, the phase, and whether it is the momentum of the system.
type Event = (f64, f32, GesturePhase, bool);

/// A steady part, a flick, and its momentum, in whole points as the system gives them.
fn gesture(dice: &mut Dice) -> Vec<Event> {
    const LIFTS: f64 = 0.78;
    let speed = |time: f64| match time {
        t if t < 0.1 => 9000.0 * t,
        t if t < 0.7 => 900.0,
        t if t < LIFTS => 900.0 + (t - 0.7) / (LIFTS - 0.7) * 3300.0,
        t => 4200.0 * (-(t - LIFTS) / 0.325).exp(),
    };
    let mut events = vec![(0.0, 0.0, GesturePhase::Began, false)];
    let (mut time, mut way, mut sent) = (0.0, 0.0, 0.0);
    while time < LIFTS || speed(time) > 30.0 {
        let next = time + dice.between(0.005, 0.012);
        way += (next - time) * (speed(time) + speed(next)) / 2.0;
        if time < LIFTS && next >= LIFTS {
            events.push((time, 0.0, GesturePhase::Ended, false));
        }
        time = next;
        let points = (way - sent).round();
        sent += points;
        events.push((time, points as f32, GesturePhase::Moved, time >= LIFTS));
    }
    events.push((time, 0.0, GesturePhase::Ended, true));
    events
}

/// How far the text went in each frame. `late`: how long each answer takes, in seconds.
fn play(events: &[Event], rate: f64, late: (f64, f64), dice: &mut Dice) -> Vec<f64> {
    let mut text = Text::new(200, late.0);
    let start = text.now + 0.0137;
    let mut events = events.iter().peekable();
    let mut before = text.place();
    let end = events.clone().last().unwrap().0 + 1.2;
    let mut steps = Vec::new();
    for frame in 1.. {
        let shown = f64::from(frame) / rate;
        if shown > end {
            break;
        }
        // The window begins its work a little after the screen is ready for it.
        let now = 1.0 + shown + dice.between(0.0, 0.0025);
        text.late = dice.between(late.0, late.1);
        text.frame_at(now);
        // An event needs a moment to the window.
        while let Some(&(time, points, phase, momentum)) =
            events.next_if(|(time, ..)| start + time + 0.001 <= now)
        {
            text.late = dice.between(late.0, late.1);
            text.trackpad(points, phase, momentum, start + time);
        }
        let place = text.place();
        steps.push(place - before);
        before = place;
    }
    steps
}

/// Of the frames where the text moves by 3 points or more: a step against the mean of the five around it.
#[derive(Debug)]
#[expect(dead_code, reason = "it is printed")]
struct Even {
    /// Half of the steps are off by less than this, and nine of ten by less than that. In percent.
    half: f64,
    most: f64,
    /// So many percent of the steps are larger than both beside them, or smaller than both, by more than 15 percent
    /// of the mean.
    zigzag: f64,
}

fn even(steps: &[f64]) -> Even {
    let mut off = Vec::new();
    let mut zigzag = 0;
    for five in steps.windows(5) {
        let mean = five.iter().sum::<f64>() / 5.0;
        if mean.abs() < 3.0 {
            continue;
        }
        off.push((five[2] - mean).abs() / mean.abs() * 100.0);
        let (before, after) = (five[2] - five[1], five[2] - five[3]);
        let least = before.abs().min(after.abs());
        zigzag += usize::from(before * after > 0.0 && least > 0.15 * mean.abs());
    }
    off.sort_by(f64::total_cmp);
    Even {
        half: off[off.len() / 2],
        most: off[off.len() * 9 / 10],
        zigzag: zigzag as f64 / off.len() as f64 * 100.0,
    }
}

/// Neither when a row came nor when a frame was drawn shows in the way of the text.
#[test]
fn the_text_moves_as_evenly_as_a_real_finger() {
    let mut wrong = Vec::new();
    for (name, late) in [
        ("terminal", (0.0, 0.0)),
        // Neovim on the same machine.
        ("editor, 1 to 2 ms", (0.001, 0.002)),
        ("editor, 5 to 30 ms", (0.005, 0.03)),
        ("editor, 80 to 120 ms", (0.08, 0.12)),
    ] {
        for rate in [120.0, 60.0] {
            let mut all = Vec::new();
            for seed in 1..=20 {
                let mut dice = Dice(seed * 0x9E37_79B9);
                let events = gesture(&mut dice);
                let steps = play(&events, rate, late, &mut dice);
                let way: f64 = steps.iter().sum();
                let hand: f32 = events.iter().map(|event| event.1).sum();
                assert!(
                    (way - f64::from(hand)).abs() <= f64::from(H) / 2.0 + 0.1,
                    "{way} {hand}"
                );
                if seed == 1 {
                    let run: Vec<_> = (steps.iter().skip(steps.len() / 2).take(18))
                        .map(|step| format!("{step:.1}"))
                        .collect();
                    println!("{name}, {rate}: {}", run.join(" "));
                }
                all.extend(steps);
            }
            let even = even(&all);
            println!("{name}, {rate}: {even:.1?}");
            let most = if late.0 > 0.05 { 5.0 } else { 3.0 };
            if even.most > 15.0 || even.zigzag >= most {
                wrong.push((name, rate, even));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
