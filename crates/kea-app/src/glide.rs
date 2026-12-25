//! The wheel and the trackpad move the text of a terminal and of an editor, both with this. So does the mouse when
//! it holds a selection over the edge of a terminal.
//!
//! **Where the text is drawn depends on the hand alone.** The events are a path with their own times, and each frame
//! shows the place of a moment before it, between two events. When an event or a row came does not show.
//!
//! What has the rows (the scrollback, or Neovim) moves them by whole ones, and Neovim needs a moment. So the grid goes
//! ahead of the text, by as many rows as the hand covers in the slowest answer. The rows that left the grid stay until
//! they are out of view. Only when a row is later than that does the text wait for it at the edge. Then it goes on
//! from there, a little faster than the hand.
//!
//! The layer and the rows that stay are adapted from Kea v1 (`src/glide.rs`, see `NOTICE.md`).

use std::cell::Cell;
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
pub const LATE: f64 = 1.0;
/// Where the text seems to be at its end already, it is so many times the slowest answer, and at least this. After a
/// key too: rows that were asked for and taken back at once do not move Neovim, so nothing says that it did both.
const LATE_AT_END: (f64, f64) = (4.0, 0.1);
/// Two places that are nearer than this are one.
const SAME: f64 = 1e-6;
/// A frame shows the place of the hand so long before it. The events of a trackpad are up to 12 ms apart, and one
/// needs a moment to come here.
const BEHIND: f64 = 0.016;
const ON_THE_WAY: f64 = 0.003;
/// After a longer time without an event, the hand was still, until one usual step before the next event.
const STILL: f64 = 0.03;
const STEP: f64 = 0.008;
/// The text catches up with the hand by this part of the time.
const FASTER: f64 = 0.1;
/// The speed of the hand is that of the last moments, in seconds.
const RECENT: f64 = 0.05;
/// The grid is at least so many rows ahead.
const AHEAD: f64 = 3.0;
/// The hand turned when it went back by this part of a row. Before that, it only shakes.
const TURN: f64 = 0.5;
/// So many rows stay around those that show, for a hand that turns.
const SPARE: usize = 4;

/// Places are in rows, down is more, and 0 is where the grid was when the text last rested.
pub struct Glide<R> {
    motion: Motion,
    beat: Beat,
    /// Where the hand wants the text: the oldest first, with the time of each.
    path: VecDeque<(f64, f64)>,
    /// The moment of the path that the last frame showed, and the time of that frame.
    shows: (f64, f64),
    /// How far a frame is behind the hand. It grows for a device whose events are further apart.
    delay: f64,
    /// Where the hand goes: 1 is down, and -1 up. And how far it went back since.
    heads: f64,
    back: f64,
    /// Where the text is drawn.
    at: f64,
    /// Where the grid is.
    grid: i64,
    /// Where it will be after each question that has no answer yet, with the time of the question.
    asked: VecDeque<(f64, i64)>,
    /// The slowest answer of the last ones, in seconds. 0: the rows are all here.
    slowest: f64,
    /// When something came: an event, or a row.
    heard: f64,
    ends: Ends,
    /// The first and the last place where the grid can be, as far as that is known.
    limits: (i64, i64),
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
    /// The mouse holds a selection over the edge.
    Pulled,
    /// Nothing holds the text: the system's momentum moves it, or a gesture ends. `since`: the last event.
    Loose { since: f64 },
    /// By itself, so many rows: after a notch, or to a whole row. `then`: the time of `left`.
    Moving { left: f64, speed: f64, then: f64 },
    /// A key or a button ended it. The text stays until the grid is back under it.
    Stopping,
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

/// The time of the frames. They are on the screen at even times, but the window begins its work on each one a little
/// sooner or later after that, or much sooner when something woke it. With that time, the text would shake.
#[derive(Debug, Default)]
struct Beat {
    /// The last one: when the window began, its even time, and how many were drawn until then.
    began: f64,
    time: f64,
    drawn: u64,
    /// The last times from one frame to the next. The one in the middle is right also when a frame was missing.
    gaps: VecDeque<f64>,
}

/// So many gaps say how far the frames are apart.
const GAPS: usize = 9;

thread_local! {
    /// How many pictures the window drew.
    static DRAWN: Cell<u64> = const { Cell::new(0) };
}

/// The window drew a picture. What it begins now is for the next moment of the screen.
pub fn drawn() {
    DRAWN.set(DRAWN.get() + 1);
}

impl Beat {
    /// The even time of the frame that the window begins at `now`, after `drawn` pictures.
    fn at(&mut self, now: f64, drawn: u64) -> f64 {
        let gap = now - self.began;
        // The window can begin again and again for one picture, until that is drawn. Without a picture, because nothing
        // changed, time goes on too.
        let is_same = drawn == self.drawn && now < self.time + self.usual().unwrap_or(0.0) * 0.9;
        if gap <= 0.0 || is_same {
            return self.time;
        }
        (self.began, self.drawn) = (now, drawn);
        if gap < STILL {
            self.gaps.push_back(gap);
            self.gaps.drain(..self.gaps.len().saturating_sub(GAPS));
        }
        let usual = self.usual().unwrap_or(gap);
        let next = self.time + usual;
        let off = now - next;
        self.time = match off > usual / 2.0 {
            // The first one, or one after a pause.
            true => now,
            false => next + off.max(-usual / 2.0) * 0.1,
        };
        self.time
    }

    fn usual(&self) -> Option<f64> {
        let mut gaps: Vec<_> = self.gaps.iter().copied().collect();
        gaps.sort_by(f64::total_cmp);
        gaps.get(gaps.len() / 2).copied()
    }
}

impl<R> Default for Glide<R> {
    fn default() -> Self {
        Glide {
            motion: Motion::Resting,
            beat: Beat::default(),
            path: VecDeque::new(),
            shows: (0.0, 0.0),
            delay: BEHIND,
            heads: 1.0,
            back: 0.0,
            at: 0.0,
            grid: 0,
            asked: VecDeque::new(),
            slowest: 0.0,
            heard: 0.0,
            ends: Ends::default(),
            limits: (i64::MIN, i64::MAX),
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
    /// Of rows that come so long after they were asked for, until one knows better.
    pub fn from_afar(slowest: f64) -> Self {
        Glide {
            slowest,
            ..Glide::default()
        }
    }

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

    /// From the text to the nearest whole row, in rows.
    pub fn to_whole(&self) -> f64 {
        self.at.round() - self.at
    }

    pub fn stops(&self) -> bool {
        self.motion == Motion::Stopping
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
        if self.motion == Motion::Stopping {
            // The rows of before come first.
            return;
        }
        self.heard = now;
        match event.ticks.filter(|_| !event.precise) {
            Some(ticks) => self.notch(-f64::from(ticks * NOTCH), now),
            None => self.drag(-f64::from(event.dy / height), event, now),
        }
    }

    /// The mouse holds a selection over the edge, and the text goes by so many rows in a second. False: it is at its
    /// end.
    pub fn pull(&mut self, speed: f64, height: f32, now: f64) -> bool {
        self.height = height;
        match self.motion {
            Motion::Stopping => return false,
            Motion::Pulled => {}
            _ => {
                self.start(now, BEHIND, now);
                self.motion = Motion::Pulled;
                return true;
            }
        }
        self.heard = now;
        let then = self.path.back().map_or(now, |(time, _)| *time);
        let rows = speed * (now - then).clamp(0.0, STILL);
        self.head(rows);
        // Rows that are late do not come as one jump.
        let most = AHEAD + speed.abs() * 0.1;
        let grid = self.grid as f64;
        let before = self.wanted();
        self.want((before + rows).clamp(grid - most, grid + most), now);
        self.wanted() != before
    }

    /// The mouse is not over the edge any more.
    pub fn let_go(&mut self, now: f64) {
        if self.motion == Motion::Pulled {
            self.motion = Motion::Loose { since: now - PAUSE };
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
        let time = event.time.unwrap_or(now);
        if begins || matches!(self.motion, Motion::Resting | Motion::Moving { .. }) {
            self.start(time - STEP, BEHIND, now);
        }
        self.motion = motion;
        if begins || rows != 0.0 {
            self.head(rows);
            // The device has its own time from one event to the next, and a frame shows a place between two.
            let gap = self.path.back().map_or(0.0, |(before, _)| time - before);
            if gap <= STILL {
                self.delay = self.delay.max(gap + ON_THE_WAY);
            }
            // At an end of the text, the hand can be beyond it. The text goes back from there at once.
            let goes_back = self.ends.top && rows > 0.0 || self.ends.bottom && rows < 0.0;
            if goes_back && self.is_back() && !self.is_there() {
                self.start(time - STEP, BEHIND, now);
            }
            self.want(self.wanted() + rows, time);
        }
    }

    fn notch(&mut self, rows: f64, now: f64) {
        if rows == 0.0 {
            return;
        }
        self.advance(now);
        if !matches!(self.motion, Motion::Moving { .. }) && !self.is_calm {
            self.start(now, 0.0, now);
        }
        self.head(rows);
        if self.is_calm {
            self.start(now, 0.0, now);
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

    fn want(&mut self, place: f64, time: f64) {
        let (first, last) = self.room();
        let place = place.clamp(first as f64, last as f64);
        if let Some(&(before, old)) = self.path.back() {
            let gap = time - before;
            if gap > STILL {
                self.path.push_back((time - STEP, old));
            }
            if gap <= 0.0 {
                return self.path.back_mut().expect("it has one").1 = place;
            }
        }
        self.path.push_back((time, place));
    }

    /// A new path from where the text is, that begins at `time`.
    fn start(&mut self, time: f64, delay: f64, now: f64) {
        self.path.clear();
        self.path.push_back((time, self.at));
        self.shows = (now - delay, now);
        self.delay = delay;
        self.back = TURN;
    }

    fn head(&mut self, rows: f64) {
        if rows * self.heads > 0.0 {
            self.back = 0.0;
        } else {
            self.back += rows.abs();
        }
        if rows != 0.0 && self.back >= TURN {
            (self.heads, self.back) = (-self.heads, 0.0);
        }
    }

    /// The part of a move until now.
    fn advance(&mut self, now: f64) {
        let Motion::Moving { left, speed, then } = self.motion else {
            return;
        };
        // A frame can be for a moment before the last notch. Back from an end of the text would be a step.
        let now = now.max(then);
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
        self.want(place, now);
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

    /// Where the grid will be when all answers are here.
    fn goal(&self) -> i64 {
        self.asked.back().map_or(self.grid, |(_, goal)| *goal)
    }

    /// The rows of the hand in a second, in the direction where it goes.
    fn speed(&self) -> f64 {
        let Some(&(last, wanted)) = self.path.back() else {
            return 0.0;
        };
        let from = last - RECENT;
        let time = RECENT.min(last - self.path[0].0).max(STEP);
        ((wanted - self.place_at(from)) * self.heads / time).max(0.0)
    }

    /// The rows to ask for now, so that they are here before the text needs them. `most`: so many can come at once
    /// without a gap.
    pub fn asks(&mut self, now: f64, most: usize) -> i64 {
        let whole = |place: f64| {
            let whole = place.round();
            match (place - whole).abs() < SAME {
                true => whole,
                false if self.heads > 0.0 => place.ceil(),
                false => place.floor(),
            }
        };
        let goal = self.goal();
        // The even time of the frame can be a little later, and the gesture is over for both or for none.
        let now = now.max(self.beat.time);
        let to = match self.motion {
            Motion::Resting | Motion::Stopping => return 0,
            Motion::Moving { left, .. } => whole(self.wanted() + left) as i64,
            // The grid comes back to the text.
            Motion::Loose { .. } if self.is_over(now) => self.wanted().round() as i64,
            Motion::Held | Motion::Pulled | Motion::Loose { .. } => {
                let ahead = match self.slowest {
                    0.0 => 0.0,
                    slowest => AHEAD + 1.5 * self.speed() * slowest,
                };
                let to = whole(self.wanted() + ahead * self.heads) as i64;
                match self.heads > 0.0 {
                    true => to.max(goal),
                    false => to.min(goal),
                }
            }
        };
        let (first, last) = self.room();
        let most = most.max(1) as i64;
        let to = to.clamp(self.grid - most, self.grid + most);
        let to = to.clamp(first, last);
        // With questions in both directions, a row that comes does not say which one it answers.
        if (to - goal) * (goal - self.grid) < 0 {
            return 0;
        }
        self.ask(to, now)
    }

    fn ask(&mut self, to: i64, now: f64) -> i64 {
        let rows = to - self.goal();
        if rows != 0 {
            self.asked.push_back((now, to));
        }
        rows
    }

    /// The grid moved the text up by `lines` (down when negative), and `out` left it, from top to bottom. `asks`: this
    /// pane asks for its rows, and does not go along with another one. False: the wheel did not do this, so the text is
    /// there at once.
    pub fn scrolled(&mut self, lines: i64, out: Vec<R>, asks: bool, now: f64) -> bool {
        if self.motion == Motion::Resting {
            self.land();
            return false;
        }
        let n = lines.unsigned_abs() as usize;
        let is_jump = out.len() != n || self.asked.is_empty();
        if asks && is_jump && self.motion != Motion::Stopping {
            // Such as a key of another client. The hand goes on from there, and nothing takes the text back.
            self.above.clear();
            self.below.clear();
            self.asked.clear();
            self.limits = (i64::MIN, i64::MAX);
            self.at = self.grid as f64;
            self.start(now - STEP, BEHIND, now);
            return false;
        }
        self.heard = now;
        let from = self.grid;
        self.grid += lines;
        let to = self.grid;
        self.limits = (self.limits.0.min(to), self.limits.1.max(to));
        let is_past = |(_, goal): &(f64, i64)| (goal - from).signum() * (goal - to).signum() <= 0;
        let answered = self.asked.iter().rposition(is_past);
        if let Some(last) = answered {
            let (then, goal) = self.asked[last];
            self.asked.drain(..=last);
            if self.motion != Motion::Stopping {
                self.slowest = (now - then).max(self.slowest * 0.95);
            }
            // More than was asked for, such as all rows of a line that is wrapped: a move ends there.
            if goal != to
                && self.asked.is_empty()
                && let Motion::Moving { speed, then, .. } = self.motion
            {
                let left = to as f64 - self.wanted();
                self.motion = Motion::Moving { left, speed, then };
            }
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
        // A key can move the grid too.
        if self.motion == Motion::Stopping && (self.asked.is_empty() || answered.is_none()) {
            self.land();
        }
        true
    }

    /// After [`Glide::scrolled`].
    pub fn shows(&mut self, ends: Ends) {
        self.ends = ends;
        let (first, last) = self.room();
        // Neovim moves by nothing for what was asked for beyond the end.
        let (mut before, mut goal) = (self.grid, self.grid);
        for (_, asked) in &mut self.asked {
            goal = (goal + *asked - before).clamp(first, last);
            before = std::mem::replace(asked, goal);
        }
    }

    /// The first and the last place where the grid can go now. At an end, one more row of a wrapped line can be there.
    fn room(&self) -> (i64, i64) {
        let (first, last) = self.limits;
        (
            first.max(if self.ends.top { self.grid - 1 } else { first }),
            last.min(if self.ends.bottom {
                self.grid + 1
            } else {
                last
            }),
        )
    }

    /// The rows that were asked for are not here yet. The text waits at the edge, and each frame asks again.
    pub fn waits(&mut self) {
        self.asked.clear();
    }

    /// No more rows come: this is the end of the text.
    pub fn ended(&mut self, now: f64) {
        let goal = self.goal();
        self.asked.clear();
        match self.motion {
            Motion::Stopping => return self.land(),
            Motion::Resting => return,
            Motion::Held | Motion::Pulled | Motion::Loose { .. } | Motion::Moving { .. } => {}
        }
        if goal > self.grid {
            self.limits.1 = self.grid;
        } else if goal < self.grid {
            self.limits.0 = self.grid;
        }
        let (first, last) = (self.limits.0 as f64, self.limits.1 as f64);
        for (_, place) in &mut self.path {
            *place = place.clamp(first, last);
        }
        if let Motion::Moving { .. } = self.motion {
            self.motion = Motion::Loose { since: now - PAUSE };
        }
        if self.is_over(now) {
            self.settle(self.grid as f64, now);
        }
    }

    /// Puts the text in its place for this frame. Also after the events that came for
    /// it: they have its time.
    pub fn step(&mut self, now: f64) -> Step {
        let now = self.beat.at(now, DRAWN.get());
        let late = match self.ends {
            _ if self.motion == Motion::Resting => return Step::default(),
            Ends {
                top: false,
                bottom: false,
            } if self.motion != Motion::Stopping => LATE,
            _ => (self.slowest * LATE_AT_END.0).clamp(LATE_AT_END.1, LATE),
        };
        // Another pane can move the grid, or leave it where it is. Then nothing was asked for here.
        let waits = |glide: &Self| {
            !glide.asked.is_empty()
                || (glide.is_over(now) && !(glide.is_there() && glide.is_back()))
        };
        self.heard = self.heard.min(now);
        let since = |glide: &Self| match glide.asked.front() {
            Some((time, _)) if glide.motion != Motion::Stopping => *time,
            _ => glide.heard,
        };
        if waits(self) && now - since(self) >= late {
            self.ended(now);
        }
        if self.motion == Motion::Resting {
            return Step {
                changed: true,
                next: None,
            };
        }
        if self.motion == Motion::Stopping {
            return Step {
                changed: false,
                next: Some(since(self) + late),
            };
        }
        self.advance(now);
        let wanted = self.wanted();
        if self.is_over(now) && (wanted - wanted.round()).abs() >= SAME {
            self.settle(wanted.round(), now);
        }
        self.follow(now);
        self.offset
            .snap([0.0, -(self.at * f64::from(self.height)) as f32]);

        let is_there = self.is_there();
        if self.is_over(now) && is_there && self.asked.is_empty() && self.is_back() {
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
            _ => waits(self).then_some(since(self) + late),
        };
        Step {
            changed: false,
            next,
        }
    }

    /// The text is where the grid is.
    fn is_back(&self) -> bool {
        (self.at - self.grid as f64).abs() < SAME
    }

    /// The text is where the hand wants it.
    fn is_there(&self) -> bool {
        (self.at - self.wanted()).abs() < SAME
    }

    /// Goes along the path, as far as there are rows.
    fn follow(&mut self, now: f64) {
        let (from, then) = self.shows;
        let time = (now - then).max(0.0);
        let far = now - self.delay - (from + time);
        // It is another moment than usual when it waited for a row, or when the delay is another one now.
        let to = from + time + far.clamp(-time * FASTER, time * FASTER);
        let first = (self.grid - self.above.len() as i64) as f64;
        let last = (self.grid + self.below.len() as i64) as f64;
        let (mut moment, mut place) = (from, self.place_at(from));
        let between = (self.path.iter().copied()).filter(|(time, _)| *time > from && *time < to);
        for (time, next) in between.chain([(to, self.place_at(to))]) {
            let edge = next.clamp(first, last);
            if edge != next {
                // It waits there for the next row.
                let part = match next == place {
                    true => 0.0,
                    false => ((edge - place) / (next - place)).clamp(0.0, 1.0),
                };
                moment += (time - moment) * part;
                place = edge;
                // A move does not ask ahead, so its next rows are as late as these.
                if let Motion::Moving { .. } = self.motion {
                    self.delay = self.delay.max(now - moment);
                }
                break;
            }
            (moment, place) = (time, next);
        }
        self.at = place.clamp(first, last);
        self.shows = (moment, now);
        // What is before that is over, but for the speed.
        let old = moment.min(now - RECENT - BEHIND);
        while self.path.len() > 1 && self.path[1].0 <= old {
            self.path.pop_front();
        }
    }

    /// Where the hand wanted the text at that time.
    fn place_at(&self, time: f64) -> f64 {
        let after = self.path.partition_point(|(at, _)| *at <= time);
        match (after.checked_sub(1), self.path.get(after)) {
            (Some(before), Some(&(to, b))) => {
                let (from, a) = self.path[before];
                a + (b - a) * (time - from) / (to - from)
            }
            (None, Some((_, first))) => *first,
            (_, None) => self.wanted(),
        }
    }

    /// A key or a button ends it. The grid is ahead of the text, so it has to go back to it before the key does
    /// something. By so many rows.
    pub fn stop(&mut self) -> i64 {
        if matches!(self.motion, Motion::Resting | Motion::Stopping) {
            return 0;
        }
        let rows = self.ask(self.at.round() as i64, self.shows.1);
        match self.asked.is_empty() {
            true => self.land(),
            // The time counts from the next frame.
            false => (self.motion, self.heard) = (Motion::Stopping, f64::INFINITY),
        }
        rows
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
        self.asked.clear();
        self.limits = (i64::MIN, i64::MAX);
        (self.grid, self.at) = (0, 0.0);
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
        pub glide: Glide<i64>,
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

    const ROWS: i64 = 40;

    impl Text {
        pub fn new(top: i64, late: f64) -> Text {
            Text {
                glide: Glide::from_afar(if late > 0.0 { 0.03 } else { 0.0 }),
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
            let rows = self.glide.asks(self.now, ROWS as usize - 1);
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
            drawn();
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
                    self.glide.scrolled(moved, out.collect(), true, self.now);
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
    fn each_picture_is_for_the_next_moment_of_the_screen_whenever_the_window_begins_it() {
        let mut beat = Beat::default();
        let mut at = |slots: f64, drawn| beat.at(10.0 + slots * FRAME, drawn) / FRAME;
        for slot in 0..12_u32 {
            at(f64::from(slot), u64::from(slot));
        }
        // Three for one picture, the first of them early. Then two in step, and one after five without a picture.
        let begins = [
            (11.1, 12),
            (12.0, 12),
            (12.7, 12),
            (13.0, 13),
            (14.0, 14),
            (20.0, 14),
        ];
        let times = begins.map(|(slots, drawn)| at(slots, drawn));
        let steps: Vec<_> = times
            .windows(2)
            .map(|two| (two[1] - two[0]).round() as i64)
            .collect();
        assert_eq!(steps, [0, 0, 1, 1, 6]);
    }

    #[test]
    fn a_steady_finger_moves_the_text_by_equal_steps_also_when_the_rows_come_late() {
        for late in [0.0, 0.004, 0.16] {
            for points in [3.0, -3.0, 17.0, 60.0] {
                let mut text = Text::new(500, late);
                text.finger(0.0, Began, false);
                let steps = text.frames(90, |text| text.finger(points, Moved, false));
                // It can wait for the first rows, at the edge of what is there.
                let wait = if late > 0.1 { 45 } else { 6 };
                for step in &steps[wait..] {
                    assert!(
                        // It catches up after the wait, a little faster than the finger.
                        (step / f64::from(points) - 1.0).abs()
                            < if late > 0.1 { 0.11 } else { 0.01 },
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
            text.finger(100.0, Moved, false);
            text.finger(0.0, Ended, false);
            let (mut speed, mut all) = (100.0, 100.0);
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
            let run = &steps[from.unwrap() + 12..150];
            assert!(run.windows(2).all(|two| two[1] <= two[0] + 0.5), "{run:?}");
        }
    }

    /// A finger moves the text by `rows` rows, and lifts. `moves`: the first row that the grid shows after so many events
    /// of the wheel. Where the grid was at last, and whether the text rests.
    fn by_hand(rows: f32, asks: bool, jump: i64, moves: impl Fn(i64, i64) -> i64) -> (i64, bool) {
        let mut glide = Glide::from_afar(0.03);
        let (mut now, mut top, mut came) = (1.0, 0, 0);
        for frame in 0..300 {
            now += FRAME;
            drawn();
            for (by, is_there) in [(came, came != 0), (jump, jump != 0 && frame == 10)] {
                if is_there {
                    let to = if by == came { moves(top, by) } else { top + by };
                    let lines = std::mem::replace(&mut top, to);
                    let count = (to - lines).unsigned_abs().min(ROWS as u64);
                    glide.scrolled(to - lines, vec![0; count as usize], asks, now);
                    glide.shows(Ends::default());
                }
            }
            glide.step(now);
            let mut event = WheelEvent::default();
            (event.time, event.precise) = (Some(now), true);
            let is_down = frame < 30;
            event.phase = [Ended, Moved, Began][usize::from(is_down) + usize::from(frame == 0)];
            event.dy = if is_down { -rows * H / 30.0 } else { 0.0 };
            if frame <= 30 {
                glide.moved(&event, H, false, now);
                glide.step(now);
            }
            came = if asks { glide.asks(now, 39) } else { 0 };
        }
        (top, glide.rests())
    }

    #[test]
    fn a_pane_that_does_not_go_along_rests_too() {
        assert_eq!(by_hand(10.0, false, 0, |top, _| top), (0, true));
    }

    #[test]
    fn a_jump_of_another_client_stays() {
        // Not back by a thousand rows. The hand goes on from there.
        let (top, rests) = by_hand(10.0, true, 1000, |top, count| top + count);
        assert!(rests && (1000..=1020).contains(&top), "{top}");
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
    fn at_the_end_a_notch_between_two_frames_does_not_move_the_text_back() {
        let mut text = Text::new(3, 0.0);
        text.frames(30, |text| text.notch(-1.0));
        assert_eq!(text.place(), 0.0);
        let mut went = Vec::new();
        for _ in 0..30 {
            text.now += FRAME;
            drawn();
            text.glide.step(text.now);
            // The picture is not drawn yet, so the next frame is for the same moment, which is before the notch.
            text.now += FRAME / 4.0;
            text.notch(-3.0);
            text.glide.step(text.now);
            went.push(text.glide.wanted());
            text.now -= FRAME / 4.0;
        }
        // Below 0 is beyond the end, where the line above can have one more row.
        assert!(went.iter().all(|place| *place <= 0.0), "{went:?}");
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

    #[test]
    fn after_a_key_that_nothing_answers_the_text_follows_the_finger_again() {
        let mut text = Text::new(500, 0.03);
        text.finger(0.0, Began, false);
        text.finger(17.0, Moved, false);
        // Neovim gets the rows and their way back at once.
        text.glide.stop();
        text.coming.clear();
        text.frames(12, |_| ());
        let place = text.place();
        text.finger(0.0, Began, false);
        text.frames(10, |text| text.finger(17.0, Moved, false));
        assert!(text.place() > place + 60.0, "{} to {}", place, text.place());
    }

    #[test]
    fn with_a_key_the_grid_goes_back_under_the_text_that_one_sees() {
        let mut text = Text::new(500, 0.03);
        text.finger(0.0, Began, false);
        text.frames(30, |text| text.finger(17.0, Moved, false));
        let (seen, top) = (text.place(), text.top);
        let rows = text.glide.stop();
        // It was ahead. The key comes after these rows, and all that is under way.
        let goal = text.coming.iter().map(|(_, rows)| rows).sum::<i64>() + top + rows;
        assert_eq!(
            (top as f64 * f64::from(H) > seen, goal),
            (true, (seen / f64::from(H)).round() as i64)
        );
        text.coming.push_back((text.now + 0.03, rows));
        assert_eq!(text.frame(), seen);
        text.frames(3, |_| ());
        assert_eq!((text.glide.rests(), text.top), (true, goal));
    }
}
