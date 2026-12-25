//! The wheel and the trackpad move the text of a terminal and of an editor, both with this.
//!
//! What has the rows (the scrollback, or Neovim) moves them by whole ones, and can be late. The window asks it for
//! the next row before that is needed, and draws the text at its place between two rows. The rows that left stay
//! until they are out of view.
//!
//! The layer and the rows that stay are adapted from Kea v1 (`src/glide.rs`, see `NOTICE.md`).

use std::collections::VecDeque;

use rune::live::Binding;
use rune::{GesturePhase, Live, WheelEvent};

/// The rows for one notch of a wheel, and how long they take, in seconds.
pub const NOTCH: f32 = 3.0;
const SLIDE: f64 = 0.135;
/// A move slows down over the last part of a row.
const TAIL: f64 = 0.5;
/// The way to a whole row, at the end of a gesture.
const SETTLE: f64 = 0.12;
/// Without fingers, a gesture is over when nothing came for so long. The momentum of the system begins before.
const PAUSE: f64 = 0.08;
/// The rows that were asked for and did not come in this time do not come: the text is at its end.
const LATE: f64 = 1.0;
/// Two places that are nearer than this are one.
const SAME: f64 = 1e-6;
/// A finger that moves again was still until so long before.
const STEP: f64 = 0.017;
/// So many rows stay around those that show, for a finger that turns back.
const SPARE: usize = 2;

/// Places are in rows, down is more, and 0 is where the grid was when the text last rested.
pub struct Glide<R> {
    motion: Motion,
    /// Where the hand wants the text, now and before: the oldest first, with the time of each.
    path: VecDeque<(f64, f64)>,
    /// The text goes along the path so much later. It grows when rows come late, so that the text moves on as
    /// evenly as the hand, and does not stop at each row.
    lag: f64,
    /// Where the hand goes: 1 is down, and -1 up.
    heads: f64,
    /// Where the text is drawn.
    at: f64,
    /// Where the grid is, and what was asked for and did not come: rows down, and rows up.
    grid: i64,
    down: i64,
    up: i64,
    /// When a row came or was asked for.
    heard: f64,
    ends: Ends,
    /// The rows that left the grid. The nearest to it are the last ones above and the first ones below.
    above: Vec<R>,
    below: Vec<R>,
    offset: Live<[f32; 2]>,
    /// Of a row, in points.
    height: f32,
    is_calm: bool,
    /// Where 0 is, for the measurements.
    #[cfg(feature = "timing")]
    base: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Motion {
    /// On a whole row.
    Resting,
    /// Fingers are on the trackpad.
    Held,
    /// Nothing holds the text: the system's momentum moves it, or a gesture ends. `since`: the last event.
    Loose { since: f64 },
    /// By itself, so many rows: after a notch, or to a whole row. `then`: the time of `left`.
    Moving { left: f64, speed: f64, then: f64 },
}

/// The first line of the text is the first one in the grid, or the last line is. Neovim does not say whether a part
/// of a wrapped one is still hidden.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Ends {
    pub top: bool,
    pub bottom: bool,
}

/// What a frame has to do.
#[derive(Debug, Default, PartialEq)]
pub struct Step {
    /// The rows are drawn in another way now.
    pub changed: bool,
    /// When the next one is due.
    pub next: Option<f64>,
}

impl<R> Default for Glide<R> {
    fn default() -> Self {
        Glide {
            motion: Motion::Resting,
            path: VecDeque::new(),
            lag: 0.0,
            heads: 1.0,
            at: 0.0,
            grid: 0,
            down: 0,
            up: 0,
            heard: 0.0,
            ends: Ends::default(),
            above: Vec::new(),
            below: Vec::new(),
            offset: Live::new([0.0, 0.0]),
            height: 0.0,
            is_calm: false,
            #[cfg(feature = "timing")]
            base: 0,
        }
    }
}

impl<R> Glide<R> {
    /// Where the layer is.
    pub fn offset(&self) -> Binding<[f32; 2]> {
        (&self.offset).into()
    }

    /// The row of the layer where the grid begins, and the rows to draw above and below the grid.
    pub fn around(&mut self) -> (i64, &mut [R], &mut [R]) {
        (self.grid, &mut self.above, &mut self.below)
    }

    /// How far the text is from the place of the grid, in rows. Above 0, it still shows what is before the grid.
    pub fn behind(&self) -> f64 {
        self.grid as f64 - self.at
    }

    /// Of a row, in points.
    pub fn height(&self) -> f32 {
        self.height
    }

    pub fn rests(&self) -> bool {
        self.motion == Motion::Resting
    }

    /// How far the text went since the start, in points.
    #[cfg(feature = "timing")]
    pub fn place(&self) -> f64 {
        (self.base as f64 + self.at) * f64::from(self.height)
    }

    /// An event of the wheel or the trackpad. `height`: of a row. `is_calm`: the system wants little motion, so only
    /// a hand moves the text.
    pub fn moved(&mut self, event: &WheelEvent, height: f32, is_calm: bool, now: f64) {
        (self.height, self.is_calm) = (height, is_calm);
        match event.ticks.filter(|_| !event.precise) {
            Some(ticks) => self.notch(-f64::from(ticks * NOTCH), now),
            None => self.drag(-f64::from(event.dy / height), event, now),
        }
    }

    fn drag(&mut self, rows: f64, event: &WheelEvent, now: f64) {
        let is_over = event.phase == GesturePhase::Ended;
        let begins = event.phase == GesturePhase::Began && !event.momentum;
        let motion = match self.motion {
            // Of a gesture that a key ended.
            Motion::Resting if event.momentum => return,
            _ if event.momentum && is_over => Motion::Loose { since: now - PAUSE },
            _ if event.momentum || is_over => Motion::Loose { since: now },
            Motion::Held => Motion::Held,
            _ if begins => Motion::Held,
            // Of a device that does not say when a gesture begins and ends.
            _ => Motion::Loose { since: now },
        };
        if begins || matches!(self.motion, Motion::Resting | Motion::Moving { .. }) {
            self.turn(now);
        }
        self.motion = motion;
        if rows != 0.0 {
            self.head(rows, now);
            self.want(self.wanted() + rows, now);
        }
    }

    fn notch(&mut self, rows: f64, now: f64) {
        if rows == 0.0 {
            return;
        }
        self.advance(now);
        if !matches!(self.motion, Motion::Moving { .. }) && !self.is_calm {
            self.turn(now);
        }
        self.head(rows, now);
        if self.is_calm {
            self.motion = Motion::Loose { since: now };
            return self.want(self.wanted() + rows, now);
        }
        let before = match self.motion {
            Motion::Moving { left, .. } if left * rows > 0.0 => left,
            _ => 0.0,
        };
        let left = before + rows;
        // When notches come evenly, what is left at each one is the same, so the speed is that of the hand.
        self.motion = Motion::Moving {
            left,
            speed: (left.abs() + TAIL) / SLIDE,
            then: now,
        };
    }

    /// Where the hand wants the text now.
    fn wanted(&self) -> f64 {
        self.path.back().map_or(self.at, |(_, place)| *place)
    }

    fn want(&mut self, place: f64, now: f64) {
        if let Some(&(time, before)) = self.path.back()
            && now - time > STEP
        {
            self.path.push_back((now - STEP, before));
        }
        self.path.push_back((now, place));
    }

    /// Goes on from where the text is.
    fn turn(&mut self, now: f64) {
        self.path.clear();
        self.path.push_back((now, self.at));
        self.lag = 0.0;
    }

    fn head(&mut self, rows: f64, now: f64) {
        if rows * self.heads < 0.0 {
            self.turn(now);
        }
        self.heads = rows.signum();
    }

    /// The part of a move until now.
    fn advance(&mut self, now: f64) {
        let Motion::Moving { left, speed, then } = self.motion else {
            return;
        };
        let rest = slow(left.abs(), speed, now - then) * left.signum();
        let mut place = self.wanted() + left - rest;
        self.motion = if rest == 0.0 {
            // Without what the parts of it lost.
            let whole = place.round();
            if (place - whole).abs() < SAME {
                place = whole;
                Motion::Loose { since: now - PAUSE }
            } else {
                Motion::Loose { since: now }
            }
        } else {
            Motion::Moving {
                left: rest,
                speed,
                then: now,
            }
        };
        self.path.push_back((now, place));
    }

    fn is_over(&self, now: f64) -> bool {
        matches!(self.motion, Motion::Loose { since } if now - since >= PAUSE - SAME)
    }

    /// Moves to a whole row, slower and slower.
    fn settle(&mut self, to: f64, now: f64) {
        let left = to - self.wanted();
        if self.is_calm {
            return self.want(to, now);
        }
        self.motion = Motion::Moving {
            left,
            speed: 2.0 * (left.abs() * TAIL).sqrt() / SETTLE,
            then: now,
        };
    }

    /// The rows to ask for now, so that the next one is here before the text needs it. They count as asked for.
    pub fn asks(&mut self, now: f64) -> i64 {
        let ahead = |place: f64| {
            let whole = place.round();
            match (place - whole).abs() < SAME {
                true => whole,
                false if self.heads > 0.0 => place.ceil(),
                false => place.floor(),
            }
        };
        let to = match self.motion {
            Motion::Resting => return 0,
            Motion::Moving { left, .. } => ahead(self.wanted() + left),
            Motion::Held | Motion::Loose { .. } => ahead(self.wanted()),
        };
        let mut rows = to as i64 - (self.grid + self.down - self.up);
        if self.ends.bottom {
            rows = rows.min((1 - self.down).max(0));
        }
        if self.ends.top {
            rows = rows.max(-(1 - self.up).max(0));
        }
        if rows != 0 {
            self.heard = now;
            self.down += rows.max(0);
            self.up += (-rows).max(0);
        }
        rows
    }

    /// The grid moved the text up by `lines` (down when negative), and `out` left it, from top to bottom. False:
    /// nobody moves the text here, so it is there at once.
    pub fn scrolled(&mut self, lines: i64, out: Vec<R>, now: f64) -> bool {
        if self.motion == Motion::Resting {
            self.land();
            return false;
        }
        let n = lines.unsigned_abs() as usize;
        self.heard = now;
        self.grid += lines;
        // More than was asked for, such as all rows of a line that is wrapped: a move ends there.
        let is_more = lines > self.down || -lines > self.up;
        // What was asked for in the other direction came before this.
        if lines > 0 {
            self.down = (self.down - lines).max(0);
            self.up = if self.heads > 0.0 { 0 } else { self.up };
        } else {
            self.up = (self.up + lines).max(0);
            self.down = if self.heads < 0.0 { 0 } else { self.down };
        }
        if is_more && let Motion::Moving { speed, then, .. } = self.motion {
            let left = (self.grid + self.down - self.up) as f64 - self.wanted();
            self.motion = Motion::Moving { left, speed, then };
        }
        if out.len() != n {
            // Rows between them are not here.
            self.above.clear();
            self.below.clear();
        } else if lines > 0 {
            self.above.extend(out);
            self.below.drain(..n.min(self.below.len()));
        } else {
            self.above.truncate(self.above.len().saturating_sub(n));
            self.below.splice(0..0, out);
        }
        let behind = self.behind();
        let above = behind.max(0.0).ceil() as usize + SPARE;
        let below = (-behind).max(0.0).ceil() as usize + SPARE;
        self.above.drain(..self.above.len().saturating_sub(above));
        self.below.truncate(below);
        true
    }

    /// After [`Glide::scrolled`].
    pub fn shows(&mut self, ends: Ends) {
        self.ends = ends;
        if ends.bottom {
            self.down = self.down.min(1);
        }
        if ends.top {
            self.up = self.up.min(1);
        }
    }

    /// No more rows come: this is the end of the text.
    pub fn ended(&mut self, now: f64) {
        (self.down, self.up) = (0, 0);
        self.path.clear();
        self.path.push_back((now, self.at));
        self.lag = 0.0;
        self.want(self.grid as f64, now);
        if self.motion != Motion::Held {
            self.motion = Motion::Loose { since: now - PAUSE };
        }
    }

    /// Puts the text in its place for this frame.
    pub fn step(&mut self, now: f64) -> Step {
        if self.motion == Motion::Resting {
            return Step::default();
        }
        if self.down + self.up > 0 && now - self.heard >= LATE {
            self.ended(now);
        }
        self.advance(now);
        let wanted = self.wanted();
        if self.is_over(now) && (wanted - wanted.round()).abs() >= SAME {
            self.settle(wanted.round(), now);
        }
        let is_late = self.follow(now);
        self.offset
            .snap([0.0, -(self.at * f64::from(self.height)) as f32]);

        let wanted = self.wanted();
        let is_there = (self.at - wanted).abs() < SAME || is_late;
        let waits = self.down + self.up > 0;
        if self.is_over(now) && is_there && !waits && (self.at - self.grid as f64).abs() < SAME {
            self.land();
            return Step {
                changed: true,
                next: None,
            };
        }
        let next = match self.motion {
            Motion::Moving { .. } => Some(now),
            _ if !is_there => Some(now),
            Motion::Loose { since } if !self.is_over(now) => Some(since + PAUSE),
            _ => waits.then_some(self.heard + LATE),
        };
        Step {
            changed: false,
            next,
        }
    }

    /// Goes to where the hand wanted the text `lag` before. True: it waits for a row.
    fn follow(&mut self, now: f64) -> bool {
        let then = now - self.lag;
        let newer = self.path.iter().skip(1);
        // An event can be stamped a little after the frame that draws it. Without a wait, that says nothing.
        let part = (self.path.iter().zip(newer)).find(|(_, (to, _))| self.lag > 0.0 && *to > then);
        let place = match part {
            Some((&(from, a), &(to, b))) => {
                a + (b - a) * ((then - from) / (to - from)).clamp(0.0, 1.0)
            }
            None => self.wanted(),
        };
        let first = (self.grid - self.above.len() as i64) as f64;
        let last = (self.grid + self.below.len() as i64) as f64;
        self.at = place.clamp(first, last);
        let is_late = (place - self.at) * self.heads > SAME;
        if is_late {
            self.lag = now - self.passed(self.at);
        }
        // What is before that is over.
        let then = now - self.lag;
        while self.path.len() > 1 && self.path[1].0 <= then {
            self.path.pop_front();
        }
        is_late
    }

    /// When the hand wanted the text there.
    fn passed(&self, place: f64) -> f64 {
        let newer = self.path.iter().skip(1);
        let mut parts = self.path.iter().zip(newer);
        let part = parts.find(|(_, (_, to))| (to - place) * self.heads >= 0.0);
        match part {
            Some((&(from, a), &(to, b))) if a != b => {
                from + (to - from) * ((place - a) / (b - a)).clamp(0.0, 1.0)
            }
            _ => self.path.front().map_or(0.0, |(time, _)| *time),
        }
    }

    /// The text is in its place, at once.
    pub fn land(&mut self) {
        #[cfg(feature = "timing")]
        {
            self.base += self.grid;
        }
        self.motion = Motion::Resting;
        self.path.clear();
        self.above.clear();
        self.below.clear();
        (self.grid, self.down, self.up) = (0, 0, 0);
        (self.at, self.lag) = (0.0, 0.0);
        self.offset.snap([0.0, 0.0]);
    }
}

/// What is left of a way after `time`: at one speed, and over the last part slower and slower.
fn slow(left: f64, speed: f64, time: f64) -> f64 {
    let even = (left - TAIL).max(0.0) / speed;
    if time < even {
        return left - speed * time;
    }
    let root = left.min(TAIL).sqrt() - speed * (time - even) / (2.0 * TAIL.sqrt());
    root.max(0.0).powi(2)
}

#[cfg(test)]
mod replay;

#[cfg(test)]
mod tests {
    use super::*;

    pub const H: f32 = 20.0;
    const FRAME: f64 = 1.0 / 60.0;

    /// A file of `lines` numbers in a window of `rows`, that answers `late` after it was asked.
    pub struct Text {
        glide: Glide<i64>,
        pub now: f64,
        top: i64,
        lines: i64,
        pub late: f64,
        is_calm: bool,
        /// When, and how many rows.
        coming: VecDeque<(f64, i64)>,
        frames: usize,
        next: Option<f64>,
    }

    const ROWS: i64 = 10;

    impl Text {
        pub fn new(top: i64, late: f64) -> Text {
            Text {
                glide: Glide::default(),
                now: 1.0,
                top,
                lines: 1000,
                late,
                is_calm: false,
                coming: VecDeque::new(),
                frames: 0,
                next: None,
            }
        }

        fn ask(&mut self) {
            let rows = self.glide.asks(self.now);
            if rows != 0 {
                // Neovim answers in the order of the questions.
                let last = self.coming.back().map_or(0.0, |(at, _)| *at);
                self.coming
                    .push_back((last.max(self.now + self.late), rows));
                self.next = self.next.or(self.glide.step(self.now).next);
            }
        }

        /// One frame, and where the text is drawn, in points from the first line. All rows that show must be there.
        fn frame(&mut self) -> f64 {
            self.frame_at(self.now + FRAME)
        }

        pub fn frame_at(&mut self, now: f64) -> f64 {
            self.now = now;
            while self.coming.front().is_some_and(|(at, _)| *at <= self.now) {
                let (_, rows) = self.coming.pop_front().unwrap();
                let top = (self.top + rows).clamp(0, self.lines - 1);
                let moved = top - self.top;
                let out = match moved > 0 {
                    true => self.top..self.top + moved,
                    false => top + ROWS..self.top + ROWS,
                };
                self.top = top;
                if moved != 0 {
                    self.glide.scrolled(moved, out.collect(), self.now);
                }
                self.glide.shows(Ends {
                    top: top == 0,
                    bottom: top + 1 == self.lines,
                });
            }
            let step = self.glide.step(self.now);
            self.next = step.next;
            self.frames += usize::from(step.next.is_some_and(|next| next <= self.now));
            self.ask();
            self.place()
        }

        pub fn place(&mut self) -> f64 {
            let behind = self.glide.behind();
            let place = self.top as f64 - behind;
            let (first, above, below) = self.glide.around();
            let rows: Vec<_> = (above.iter().copied())
                .chain(self.top..self.top + ROWS)
                .chain(below.iter().copied())
                .collect();
            assert!(rows.windows(2).all(|two| two[1] == two[0] + 1), "{rows:?}");
            assert!(
                rows[0] as f64 <= place && place + ROWS as f64 <= rows[rows.len() - 1] as f64 + 1.0
            );
            assert!((self.glide.offset.get()[1] / H + (first as f64 - behind) as f32).abs() < 1e-3);
            place * f64::from(H)
        }

        fn event(&mut self, event: WheelEvent) {
            self.glide.moved(&event, H, self.is_calm, self.now);
            self.glide.step(self.now);
            self.ask();
        }

        /// Down by so many points.
        fn finger(&mut self, points: f32, phase: GesturePhase, momentum: bool) {
            self.trackpad(points, phase, momentum, self.now);
        }

        /// `time`: when the hand made it.
        pub fn trackpad(&mut self, points: f32, phase: GesturePhase, momentum: bool, time: f64) {
            let mut event = WheelEvent::default();
            event.time = Some(time);
            (event.dy, event.phase) = (-points, phase);
            (event.momentum, event.precise) = (momentum, true);
            self.event(event);
        }

        fn notch(&mut self, ticks: f32) {
            let mut event = WheelEvent::default();
            event.ticks = Some(-ticks);
            self.event(event);
        }

        /// So many frames, and how far the text went in each.
        fn frames(&mut self, count: usize, mut each: impl FnMut(&mut Text)) -> Vec<f64> {
            let mut before = self.place();
            let steps = (0..count).map(|_| {
                each(self);
                let place = self.frame();
                let step = place - before;
                before = place;
                step
            });
            steps.collect()
        }

        fn rests(&mut self) {
            self.frames(150, |_| ());
            assert!(self.glide.rests() && self.coming.is_empty());
            assert_eq!(self.next, None);
        }
    }

    use GesturePhase::{Began, Ended, Moved};

    #[test]
    fn a_steady_finger_moves_the_text_by_equal_steps_also_when_the_rows_come_late() {
        for late in [0.0, 0.004, 0.16] {
            for points in [3.0, -3.0, 17.0, 90.0] {
                let mut text = Text::new(500, late);
                text.finger(0.0, Began, false);
                let steps = text.frames(90, |text| text.finger(points, Moved, false));
                // It can wait for the first rows, at the edge of what is there.
                let wait = if late > 0.1 { 45 } else { 3 };
                for step in &steps[wait..] {
                    assert!(
                        (step - f64::from(points)).abs() < 0.01,
                        "{late} {points}: {steps:?}"
                    );
                }
                assert!(steps.iter().all(|step| step * f64::from(points) >= 0.0));
                text.finger(0.0, Ended, false);
                text.rests();
                // Nothing is lost, and it rests on the nearest row.
                let whole = (90.0 * points / H).round();
                assert_eq!(text.top - 500, whole as i64, "{late} {points}");
            }
        }
    }

    #[test]
    fn a_flick_runs_out_and_loses_nothing() {
        for late in [0.0, 0.16] {
            let mut text = Text::new(0, late);
            text.finger(0.0, Began, false);
            text.finger(400.0, Moved, false);
            text.finger(0.0, Ended, false);
            let (mut speed, mut all) = (400.0, 400.0);
            let steps = text.frames(200, |text| {
                speed *= 0.95;
                all += speed;
                text.finger(speed, Moved, true);
            });
            text.finger(0.0, Ended, true);
            text.rests();
            assert_eq!(text.top, (all / H).round() as i64);
            // Slower and slower, after the wait.
            let from = steps
                .iter()
                .position(|step| *step == steps.iter().copied().fold(0.0, f64::max));
            let run = &steps[from.unwrap()..150];
            assert!(run.windows(2).all(|two| two[1] <= two[0] + 0.5), "{run:?}");
        }
    }

    #[test]
    fn a_new_notch_makes_the_way_longer_and_keeps_the_speed() {
        for late in [0.0, 0.004, 0.16] {
            let mut text = Text::new(500, late);
            let mut frame = 0;
            // One each 100 ms.
            let steps = text.frames(60, |text| {
                if frame % 6 == 0 {
                    text.notch(1.0);
                }
                frame += 1;
            });
            for step in &steps[25..] {
                assert!((step - 10.0).abs() < 1.0, "{late}: {steps:?}");
            }
            text.rests();
            assert_eq!(text.top, 530);
        }
        // One alone takes its time.
        let mut text = Text::new(500, 0.0);
        text.notch(1.0);
        let steps = text.frames(9, |_| ());
        assert!(
            steps[6] > 0.0 && (steps.iter().sum::<f64>() - 60.0).abs() < 0.01,
            "{steps:?}"
        );
    }

    #[test]
    fn with_little_motion_a_notch_is_there_at_once_and_the_finger_still_moves_the_text() {
        let mut text = Text::new(500, 0.0);
        text.is_calm = true;
        text.notch(1.0);
        assert_eq!(text.frame(), 503.0 * 20.0);
        text.finger(0.0, Began, false);
        text.finger(7.0, Moved, false);
        assert_eq!(text.frame().round(), 503.0 * 20.0 + 7.0);
        text.finger(0.0, Ended, false);
        text.rests();
        assert_eq!(text.top, 503);
    }

    #[test]
    fn at_the_end_of_the_file_it_stops_and_goes_back_at_once() {
        for late in [0.0, 0.16] {
            let mut text = Text::new(3, late);
            text.finger(0.0, Began, false);
            text.frames(60, |text| text.finger(-10.0, Moved, false));
            assert_eq!((text.top, text.place()), (0, 0.0));
            let steps = text.frames(30, |text| text.finger(10.0, Moved, false));
            assert!(steps[1..5].iter().sum::<f64>() > 0.0, "{late} {steps:?}");
            assert!((steps[29] - 10.0).abs() < 0.01);
            text.finger(0.0, Ended, false);
            text.rests();
            assert_eq!(text.place(), text.top as f64 * f64::from(H));
        }
    }

    #[test]
    fn a_finger_that_holds_still_needs_no_frames_and_a_key_ends_the_momentum() {
        let mut text = Text::new(500, 0.004);
        text.finger(0.0, Began, false);
        text.finger(50.0, Moved, false);
        text.frames(10, |_| ());
        let frames = text.frames;
        text.frames(120, |_| ());
        // Between two rows, under the finger.
        assert_eq!((text.frames, text.place()), (frames, 502.5 * 20.0));
        text.finger(0.0, Ended, false);
        text.finger(100.0, Moved, true);
        text.frames(3, |_| ());
        text.glide.land();
        let top = text.top;
        text.frames(10, |text| text.finger(100.0, Moved, true));
        assert_eq!((text.top, text.glide.rests()), (top, true));
    }
}
