//! Where everything of a tab is in the window: plain numbers, from the layout that the server gives.
//! All of them are in points. In a split, the parts touch, and the
//! line between two of them is drawn over the edge of one.

use std::num::NonZeroU16;

use kea_client::{Axis, Cells, Direction, Layout, Pane, PaneId, Size};

/// The whole of a split, in the shares of the server.
const WHOLE: f32 = 10_000.0;
/// The header of a pane, a page, or the sidebar, with the line under it.
pub const TITLE: f32 = 44.0;

/// The sizes that several parts share. A size of only one part stays with that part, and the sizes of texts are in
/// `theme.rs`. Every part takes its edges from them, so that what is near lines up. From the edge of a
/// part to its words and signs, on both sides.
pub const EDGE: f32 = 14.0;
/// Between two things beside each other.
pub const STEP: f32 = 8.0;
/// How wide a sign looks, so words after one begin at `EDGE + SIGN + STEP`.
pub const SIGN: f32 = 16.0;
/// Its box stands out so far on each side, because some logos need more room.
pub const OVER: f32 = 2.0;
/// The height of a row of one line.
pub const ROW: f32 = 32.0;
/// The height of a button, and of a small one in a header or a row.
pub const BUTTON: f32 = 28.0;
pub const SMALL_BUTTON: f32 = 24.0;
/// The size of an icon.
pub mod icon {
    /// Before a name, and alone in a button.
    pub const FULL: f32 = 16.0;
    /// In a small button.
    pub const SMALL: f32 = 14.0;
    /// Beside small words, and a logo, which fills its box.
    pub const TINY: f32 = 12.0;
}
/// The room around the rows of a terminal and of an editor: top, right, bottom, left. Above that is [`rest`].
pub const ROOM: [f32; 4] = [10.0, SIDE, 8.0, SIDE];
/// What is free at each side of them, so that no letter touches the line between two panes. What is left of a column is
/// at the right.
const SIDE: f32 = 4.0;
/// From the edge of a page or a header to what is in it, on both sides: its words, its cards, and the cross.
pub const INNER: f32 = 16.0;
/// The corners. What lies in something else has the outer corner less the distance, so that both run parallel.
pub mod round {
    /// What holds rows or words of its own: what floats, a card of a page, and a block of code.
    pub const CARD: f32 = 14.0;
    /// What one can choose or press, and a field: a row, a button, and a small name that shows over one. It lies
    /// [`super::INSET`] from the edge of a card.
    pub const CONTROL: f32 = 8.0;
    /// What lies in a control or a row: a part of it, and a small button.
    pub const PART: f32 = 6.0;
    /// A box to tick.
    pub const TICK: f32 = 4.0;
}
/// From the edge of a card to the ground of a row in it.
pub const INSET: f32 = round::CARD - round::CONTROL;
/// The room of a line, and of what one can grab to move it.
pub const LINE: f32 = 1.0;
/// How thick a line is drawn. Rune draws a border below one pixel as one whole pixel of the screen.
pub const HAIR: f32 = 0.5;
const GRAB: f32 = 7.0;
/// A border that somebody drags leaves so much of the pane on each side: its width, or its height.
const LEAST: (f32, f32) = (120.0, 84.0);

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The line between two parts of a split.
#[derive(Debug, Clone, PartialEq)]
pub struct Border {
    pub between: Between,
    pub line: Rect,
    /// Where one can grab it.
    pub grab: Rect,
    /// The size of the split along its axis.
    whole: f32,
    /// How far it can move, to the left or up (below 0), and to the right or down.
    can_move: (f32, f32),
}

/// Names a border as `pane.resize` does: it is the nearest one on this side of each of the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Between {
    /// On the left or above.
    pub before: PaneId,
    pub after: PaneId,
    pub axis: Axis,
}

/// How far a border moves, in 1/10,000 of its split. Below 0: to the left, or up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    pub between: Between,
    pub by: i32,
}

impl Border {
    pub fn moved(&self, points: f32) -> Move {
        let points = points.clamp(self.can_move.0, self.can_move.1);
        Move {
            between: self.between,
            by: (points / self.whole.max(1.0) * WHOLE).round() as i32,
        }
    }
}

impl Move {
    /// What `pane.resize` gets for it: a pane that grows, on which side, and by how many percent.
    pub fn grows(&self) -> Option<(PaneId, Direction, f64)> {
        let Between {
            before,
            after,
            axis,
        } = self.between;
        let (pane, direction) = match (axis, self.by) {
            (_, 0) => return None,
            (Axis::Row, 1..) => (before, Direction::Right),
            (Axis::Row, _) => (after, Direction::Left),
            (Axis::Column, 1..) => (before, Direction::Down),
            (Axis::Column, _) => (after, Direction::Up),
        };
        Some((pane, direction, f64::from(self.by.unsigned_abs()) / 100.0))
    }

    /// The layout as the server will have it. Without that border, it stays as it is.
    pub fn apply(&self, layout: &mut Layout) {
        let Layout::Split { axis, parts } = layout else {
            return;
        };
        let at = |pane| parts.iter().position(|part| has(&part.layout, pane));
        let (Some(before), Some(after)) = (at(self.between.before), at(self.between.after)) else {
            return;
        };
        if before == after {
            self.apply(&mut parts[before].layout);
        } else if *axis == self.between.axis && after == before + 1 {
            let both = i32::from(parts[before].share) + i32::from(parts[after].share);
            let share = (i32::from(parts[before].share) + self.by).clamp(0, both);
            // Both came from a `u16`, and together they are at most the whole.
            parts[before].share = share as u16;
            parts[after].share = (both - share) as u16;
        }
    }
}

/// The panes of a layout and where they are, and the borders between them.
pub struct Places<'a> {
    pub panes: Vec<(&'a Pane, Rect)>,
    pub borders: Vec<Border>,
}

pub fn place(layout: &Layout, area: Rect) -> Places<'_> {
    let mut places = Places {
        panes: Vec::new(),
        borders: Vec::new(),
    };
    add(layout, area, &mut places);
    places
}

fn add<'a>(layout: &'a Layout, area: Rect, to: &mut Places<'a>) {
    let (axis, parts) = match layout {
        Layout::Pane(pane) => return to.panes.push((pane, area)),
        Layout::Split { axis, parts } => (*axis, parts),
    };
    let (start, whole) = match axis {
        Axis::Row => (area.x, area.w),
        Axis::Column => (area.y, area.h),
    };
    // On whole points, so that lines are sharp and no gap is between two parts.
    let edge = |shares: u32| (start + whole * shares as f32 / WHOLE).round();
    let along = |from: f32, to: f32| match axis {
        Axis::Row => Rect {
            x: from,
            w: to - from,
            ..area
        },
        Axis::Column => Rect {
            y: from,
            h: to - from,
            ..area
        },
    };
    let (mut shares, mut from) = (0, start);
    let mut before: Option<(&Layout, f32)> = None;
    for (at, part) in parts.iter().enumerate() {
        shares += u32::from(part.share);
        let until = match at + 1 == parts.len() {
            true => start + whole,
            false => edge(shares),
        };
        if let Some((before, began)) = before {
            // The last column of the part before, or the first row of the one after.
            let line = match axis {
                Axis::Row => along(from - LINE, from),
                Axis::Column => along(from, from + LINE),
            };
            let least = match axis {
                Axis::Row => LEAST.0,
                Axis::Column => LEAST.1,
            };
            let middle = from + if axis == Axis::Row { -LINE } else { LINE } / 2.0;
            to.borders.push(Border {
                between: Between {
                    before: last(before),
                    after: first(&part.layout),
                    axis,
                },
                line,
                grab: along(middle - GRAB / 2.0, middle + GRAB / 2.0),
                whole,
                can_move: (
                    (began + least - from).min(0.0),
                    (until - least - from).max(0.0),
                ),
            });
        }
        add(&part.layout, along(from, until), to);
        before = Some((&part.layout, from));
        from = until;
    }
}

/// The size of the terminal or the editor in a pane, with this room around its rows. `cell` is in points, and `scale` has
/// the pixels of one.
pub fn size(pane: Rect, room: [f32; 4], cell: (f32, f32), scale: f32) -> Size {
    let count = |room: f32, one: f32| {
        // As a cast stops at the limits of the type, only 0 is left to avoid.
        NonZeroU16::new((room / one) as u16).unwrap_or(NonZeroU16::MIN)
    };
    let [top, right, bottom, left] = room;
    let (w, h) = (pane.w - left - right, pane.h - TITLE - top - bottom);
    Size {
        cols: count(w, cell.0),
        rows: count(h, cell.1),
        cell_width: (cell.0 * scale).round() as u16,
        cell_height: (cell.1 * scale).round() as u16,
    }
}

/// What a pane has free above its first row, besides [`ROOM`]: the part of its height that makes no whole row. So the
/// room below the last row stays the same. The first lines of panes beside each other are level, so the least of theirs
/// counts, and the others have more below. Each pane has the height of its rows, and is one of `all`.
pub fn rest(pane: (Rect, f32), all: &[(Rect, f32)]) -> f32 {
    let own = |(at, height): (Rect, f32)| {
        let room = at.h - TITLE - ROOM[0] - ROOM[2];
        // The one row that is always there can be higher than the room.
        if room > height {
            (room % height).floor()
        } else {
            0.0
        }
    };
    let beside = || all.iter().filter(|other| other.0.y == pane.0.y);
    let least = beside().map(|other| own(*other)).fold(f32::MAX, f32::min);
    let highest = beside().map(|(_, height)| *height).fold(0.0, f32::max);
    // The words stand in the middle of a row, and the rows of an editor are higher.
    (least + ((highest - pane.1) / 2.0).floor()).min(own(pane))
}

/// What fits over the whole tab, with the room around it that an editor has.
pub fn cells(area: Rect, cell: (f32, f32)) -> Cells {
    let below_title = Rect {
        h: area.h + TITLE,
        ..area
    };
    let Size { cols, rows, .. } = size(below_title, ROOM, cell, 1.0);
    Cells { cols, rows }
}

/// The pane on this side of a place: of those that touch it there, the one beside most of it, and
/// then the first. `None`: it is at that edge.
pub fn neighbour(panes: &[(&Pane, Rect)], here: &Rect, side: Direction) -> Option<PaneId> {
    let beside = panes.iter().filter_map(|(pane, there)| {
        // The first one is left of the second, or above it.
        let (a, b) = match side {
            Direction::Right | Direction::Down => (here, there),
            Direction::Left | Direction::Up => (there, here),
        };
        let (gap, start, end) = match side {
            Direction::Left | Direction::Right => {
                (b.x - (a.x + a.w), a.y.max(b.y), (a.y + a.h).min(b.y + b.h))
            }
            Direction::Up | Direction::Down => {
                (b.y - (a.y + a.h), a.x.max(b.x), (a.x + a.w).min(b.x + b.w))
            }
        };
        (gap.abs() < LINE && end > start).then_some((pane.id, end - start))
    });
    let most = beside.reduce(|most, next| if next.1 > most.1 { next } else { most });
    most.map(|(pane, _)| pane)
}

pub fn has(layout: &Layout, pane: PaneId) -> bool {
    match layout {
        Layout::Pane(one) => one.id == pane,
        Layout::Split { parts, .. } => parts.iter().any(|part| has(&part.layout, pane)),
    }
}

// A split of the server has at least two parts. ID 0 stands for a pane of one that has none.

pub fn first(layout: &Layout) -> PaneId {
    match layout {
        Layout::Pane(pane) => pane.id,
        Layout::Split { parts, .. } => parts.first().map_or(PaneId(0), |p| first(&p.layout)),
    }
}

fn last(layout: &Layout) -> PaneId {
    match layout {
        Layout::Pane(pane) => pane.id,
        Layout::Split { parts, .. } => parts.last().map_or(PaneId(0), |p| last(&p.layout)),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use kea_client::{Content, Part};

    pub fn pane(id: u64) -> Layout {
        Layout::Pane(Pane {
            id: PaneId(id),
            name: None,
            folder: std::ffi::OsString::from("/").into(),
            content: Content::Empty,
        })
    }

    pub fn split(axis: Axis, parts: impl IntoIterator<Item = (u16, Layout)>) -> Layout {
        let parts = parts.into_iter();
        let parts = parts.map(|(share, layout)| Part { share, layout });
        Layout::Split {
            axis,
            parts: parts.collect(),
        }
    }

    /// 1 on the left, and on the right 2 above 3 and 4, which are side by side.
    pub fn nested() -> Layout {
        let below = split(Axis::Row, [(5000, pane(3)), (5000, pane(4))]);
        let right = split(Axis::Column, [(2500, pane(2)), (7500, below)]);
        split(Axis::Row, [(6000, pane(1)), (4000, right)])
    }

    pub const AREA: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 1001.0,
        h: 660.0,
    };

    fn rects(layout: &Layout, area: Rect) -> Vec<(u64, [f32; 4])> {
        let places = place(layout, area).panes;
        let places = places.iter().map(|(p, r)| (p.id.0, [r.x, r.y, r.w, r.h]));
        places.collect()
    }

    #[test]
    fn nested_splits_fill_the_window_without_gaps() {
        let expected = [
            (1, [0.0, 0.0, 601.0, 660.0]),
            (2, [601.0, 0.0, 400.0, 165.0]),
            (3, [601.0, 165.0, 200.0, 495.0]),
            (4, [801.0, 165.0, 200.0, 495.0]),
        ];
        assert_eq!(rects(&nested(), AREA), expected);
        // Also when the shares do not add up to the whole, and when there is no space at all.
        let thirds = [1, 2, 3].map(|id| (3333, pane(id)));
        let [.., (_, [x, _, w, _])] = rects(&split(Axis::Row, thirds), AREA)[..] else {
            panic!("no panes");
        };
        assert_eq!(x + w, AREA.w);
        for (_, [_, _, w, h]) in rects(&nested(), Rect::default()) {
            assert_eq!((w, h), (0.0, 0.0));
        }
    }

    #[test]
    fn a_moved_border_is_the_one_that_was_grabbed() {
        let layout = nested();
        let between = |border: &Border| (border.between.before.0, border.between.after.0);
        let borders = place(&layout, AREA).borders;
        let ids: Vec<_> = borders.iter().map(between).collect();
        assert_eq!(ids, [(1, 2), (2, 3), (3, 4)]);
        // The outer one, by a tenth of the window.
        let to_the_left = borders[0].moved(-100.1);
        let grows = Some((PaneId(2), Direction::Left, 10.0));
        assert_eq!(to_the_left.grows(), grows);
        let mut moved = layout.clone();
        to_the_left.apply(&mut moved);
        assert_eq!(rects(&moved, AREA)[0].1[2], 501.0);
        // The inner one, which has the same axis. It stops before a pane gets too small.
        let to_the_right = borders[2].moved(500.0);
        let mut moved = layout.clone();
        to_the_right.apply(&mut moved);
        assert_eq!(rects(&moved, AREA)[0], rects(&layout, AREA)[0]);
        assert_eq!(rects(&moved, AREA)[3].1[2], LEAST.0);
        // The pane went while somebody dragged.
        let mut gone = split(Axis::Row, [(6000, pane(1)), (4000, pane(4))]);
        let before = gone.clone();
        borders[1].moved(50.0).apply(&mut gone);
        assert_eq!(gone, before);
    }

    #[test]
    fn a_side_has_the_pane_that_touches_most_of_it() {
        use Direction::*;
        let next = |layout: &Layout, from, side| {
            let panes = place(layout, AREA).panes;
            let from = panes.iter().find(|(pane, _)| pane.id.0 == from);
            neighbour(&panes, &from.unwrap().1, side).map(|pane| pane.0)
        };
        for (from, side, to) in [
            // 3 is beside more of 1 than 2 is, and 4 does not touch it.
            (1, Right, Some(3)),
            (2, Left, Some(1)),
            // 3 and 4 share the space below 2.
            (2, Down, Some(3)),
            (4, Up, Some(2)),
            (4, Left, Some(3)),
            (3, Left, Some(1)),
            (3, Right, Some(4)),
            (1, Left, None),
            (1, Down, None),
            (2, Up, None),
            (4, Right, None),
        ] {
            assert_eq!(next(&nested(), from, side), to, "{from} {side:?}");
        }
    }

    #[test]
    fn a_terminal_gets_the_whole_cells_that_fit() {
        let size = |w, h| {
            let size = size(Rect { w, h, ..AREA }, ROOM, (8.0, 20.0), 1.5);
            (size.cols.get(), size.rows.get(), size.cell_width)
        };
        let (w, h) = (80.0 * 8.0 + ROOM[1] + ROOM[3], 24.0 * 20.0 + TITLE + 18.0);
        assert_eq!(size(w, h), (80, 24, 12));
        assert_eq!(size(w - 0.5, h - 0.5), (79, 23, 12));
        assert_eq!(size(3.0, 3.0), (1, 1, 12));
    }

    #[test]
    fn the_height_that_makes_no_whole_row_is_above_the_first_one() {
        let at = |y, h| Rect { y, h, ..AREA };
        let rests = |all: &[_]| all.iter().map(|one| rest(*one, all)).collect::<Vec<_>>();
        // 24 rows of 20, and the room around them.
        let whole = 24.0 * 20.0 + TITLE + 18.0;
        for more in [0.0, 1.0, 7.5, 19.0] {
            assert_eq!(rests(&[(at(0.0, whole + more), 20.0)]), [more.floor()]);
        }
        assert_eq!(rests(&[(at(0.0, whole + 20.0), 20.0)]), [0.0]);
        assert_eq!(rests(&[(at(0.0, 3.0), 20.0)]), [0.0]);
        // Beside a split, the first lines are level, and the pane below has its own.
        let split = [
            (0.0, whole + 15.0),
            (0.0, whole + 4.0),
            (whole, whole + 9.0),
        ];
        let split = split.map(|(y, h)| (at(y, h), 20.0));
        assert_eq!(rests(&split), [4.0, 4.0, 9.0]);
    }
}
