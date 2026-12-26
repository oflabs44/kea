//! The cells of a terminal as rows of Rune's grid. Characters that must join up (lines and blocks) are
//! drawn as shapes, because those of a font leave gaps between rows.
//!
//! Adapted from Kea v1 (`src/term.rs` and the row drawing in `src/main.rs`, see `NOTICE.md`).

use kea_client::look::CursorStyle;
use kea_client::theme::{CONTRAST, LEAST, contrast};
use kea_term::{Cell, CursorShape, Rgb, Underline, Width};
use rune::{Color, El, GridRow, Shape, Span, TextDecoration, TextStyle};

use crate::theme::Theme;

/// The width of the lines of boxes, and of the outline of a cursor, in points.
const LINE: f32 = 1.0;
/// The width of a cursor that is a line, in points.
const CURSOR_LINE: f32 = 2.0;

/// The sides with a line, of a card that stands free: the upper one, the right, the lower, and the left.
pub const AROUND: [f32; 4] = [LINE; 4];

/// The look of all that floats over the rest: a ground of its own, and thin lines at its sides. No side has a line where
/// it meets a line that is there already.
pub fn floating(card: El, lines: [f32; 4], theme: &Theme) -> El {
    (card.fill(rgb(theme.floats))).border_sides(lines, rgb(theme.line))
}

/// What every row needs.
#[derive(Clone, Copy)]
pub struct Look {
    pub font: TextStyle,
    /// The width and height of a cell, in points.
    pub cell: (f32, f32),
    /// Behind the rows. A cell with this background draws none.
    pub behind: Rgb,
    /// How a cursor that is a block looks.
    pub block: CursorStyle,
    /// In a light theme: the 16 colours, and the colour for text that one cannot read on one of them. They are dark
    /// there, and so are "black" and "white", which programs write on them.
    pub on_named: Option<([Rgb; 16], Rgb)>,
}

/// The cells of a row that are selected.
#[derive(Clone, Copy, PartialEq)]
pub struct Selected {
    /// The first column, and the one after the last.
    pub cols: (u16, u16),
    pub behind: Rgb,
    /// For text that nobody could read there in its own colour.
    pub ink: Rgb,
}

/// The cursor on a row: at this column, in this colour.
#[derive(Clone, Copy, PartialEq)]
pub struct Cursor {
    pub col: u16,
    pub shape: CursorShape,
    pub color: Rgb,
}

/// How the text of some cells is drawn.
#[derive(Clone, Copy, PartialEq)]
struct Style {
    color: Rgb,
    background: Rgb,
    line_color: Rgb,
    bold: bool,
    italic: bool,
    strikethrough: bool,
    underline: Underline,
}

impl Style {
    fn of(cell: &Cell) -> Style {
        let (mut color, mut background) = (cell.color, cell.background);
        if cell.inverse {
            std::mem::swap(&mut color, &mut background);
        }
        if cell.faint {
            let mix =
                |n: usize| ((u16::from(color[n]) * 3 + u16::from(background[n]) * 2) / 5) as u8;
            color = [mix(0), mix(1), mix(2)];
        }
        if cell.invisible {
            color = background;
        }
        Style {
            color,
            background,
            line_color: cell.line_color.unwrap_or(color),
            bold: cell.bold,
            italic: cell.italic,
            strikethrough: cell.strikethrough,
            underline: cell.underline,
        }
    }

    fn span(self, start: usize, end: usize) -> Span {
        let span = Span::new(start, end).color(rgb(self.color));
        let span = if self.bold { span.bold() } else { span };
        if self.italic { span.italic() } else { span }
    }

    fn lines(self, start: usize, end: usize) -> impl Iterator<Item = TextDecoration> {
        let line = TextDecoration::underline(start..end).color(rgb(self.line_color));
        let under = match self.underline {
            Underline::None => None,
            Underline::Single => Some(line),
            Underline::Double => Some(line.double()),
            Underline::Curly => Some(line.wavy()),
            Underline::Dotted => Some(line.dotted()),
            Underline::Dashed => Some(line.dashed()),
        };
        let through = (self.strikethrough)
            .then(|| TextDecoration::strikethrough(start..end).color(rgb(self.color)));
        under.into_iter().chain(through)
    }
}

pub fn rgb([r, g, b]: Rgb) -> Color {
    Color::srgb(u32::from_be_bytes([0, r, g, b]))
}

/// One row. Its line has one byte for each column: ASCII, and a space under every other character,
/// which is pinned to its column so that it cannot move those after it. `shape`: what else is drawn
/// on it.
pub fn row(
    cells: &[Cell],
    cursor: Option<Cursor>,
    selected: Option<Selected>,
    look: &Look,
    shape: Shape,
) -> GridRow {
    let (w, h) = look.cell;
    let mut line = String::with_capacity(cells.len());
    let mut runs: Vec<(usize, usize, Style)> = Vec::new();
    let mut pinned = Vec::new();
    let (mut shape, mut blocks) = (shape, Blocks::default());
    let mut over = None;
    let mut col = 0;
    while col < cells.len() {
        let cell = &cells[col];
        let width = match cell.width {
            Width::Wide if col + 1 < cells.len() => 2,
            _ => 1,
        };
        let end = col + width;
        let mut style = Style::of(cell);
        if let Some((named, ink)) = look.on_named
            && !cell.invisible
            && named.contains(&style.background)
            // Not a sign that is a picture, such as the arrows of a prompt.
            && cell.text.starts_with(|c: char| c.is_alphanumeric() || c.is_ascii_punctuation())
            && contrast(style.color, style.background) < LEAST.min(contrast(ink, style.background))
        {
            style.color = ink;
        }
        if let Some(selected) = selected.filter(|s| (s.cols.0..s.cols.1).contains(&(col as u16))) {
            style.background = selected.behind;
            if cell.invisible {
                style.color = selected.behind;
            } else if contrast(style.color, selected.behind) < CONTRAST {
                style.color = selected.ink;
            }
        }
        let place = [col as f32 * w, 0.0, width as f32 * w, h];
        let mut is_covered = false;
        if let Some(cursor) = cursor.filter(|c| (col..end).contains(&usize::from(c.col))) {
            match cursor.shape {
                CursorShape::Block if look.block == CursorStyle::Solid => {
                    style.color = match look.behind == cursor.color {
                        // Text on a background like the cursor would be gone.
                        true => style.background,
                        // Not the background of the cell: on a match of a search nobody could read it.
                        false => look.behind,
                    };
                    style.background = cursor.color;
                    is_covered = true;
                }
                shape => over = Some((shape, place, rgb(cursor.color))),
            }
        }
        // Under a block, a character is by itself: half of a ligature would have the colour of the block's text.
        if width == 1 && cell.text.len() == 1 && !is_covered {
            line.push_str(&cell.text);
        } else {
            line.extend(std::iter::repeat_n(' ', width));
            if let Some(lines) = BoxLines::of(&cell.text) {
                shape = lines.draw(shape, place, rgb(style.color));
            } else if let Some((parts, alpha)) = block(&cell.text) {
                blocks.add(parts, place, rgb(style.color).alpha(alpha));
            } else if !cell.text.is_empty() {
                pinned.push((col, width, &cell.text, style));
            }
        }
        match runs.last_mut() {
            Some((_, last, same)) if *same == style => *last = end,
            _ => runs.push((col, end, style)),
        }
        col = end;
    }
    let spans = runs
        .iter()
        .map(|(start, end, style)| style.span(*start, *end));
    let mut row = GridRow::new(line, spans.collect(), look.font).text_decorations(
        runs.iter()
            .flat_map(|(start, end, s)| s.lines(*start, *end)),
    );
    for (start, end, style) in &runs {
        if style.background != look.behind {
            row = row.fill(*start as u16, *end as u16, rgb(style.background));
        }
    }
    for (col, width, text, style) in pinned {
        let span = vec![style.span(0, text.len())];
        let color = rgb(style.color);
        row = row.cell_rich(
            col as u16,
            width as u16,
            text.clone(),
            span,
            look.font,
            color,
        );
    }
    shape = blocks.draw(shape);
    if let Some((cursor, place, color)) = over {
        shape = draw_cursor(shape, cursor, look.block, place, color);
    }
    row.shape(shape)
}

/// A cursor that does not cover its cell. `block`: what a block looks like, with the measures of Kea v1.
fn draw_cursor(
    shape: Shape,
    cursor: CursorShape,
    block: CursorStyle,
    [x, y, w, h]: [f32; 4],
    color: Color,
) -> Shape {
    let tint = |alpha| shape.clone().rect([x, y, w, h], color.alpha(alpha));
    let around = |shape: Shape| {
        shape
            .rect([x, y, w, LINE], color)
            .rect([x, y + h - LINE, w, LINE], color)
            .rect([x, y + LINE, LINE, h - 2.0 * LINE], color)
            .rect([x + w - LINE, y + LINE, LINE, h - 2.0 * LINE], color)
    };
    match cursor {
        CursorShape::Block => match block {
            CursorStyle::Soft => tint(0.42),
            CursorStyle::Underline => tint(0.16).rect([x, y + h - 3.0, w, 3.0], color),
            CursorStyle::Outline => around(tint(0.3)),
            // It covers its cell, in `row`.
            CursorStyle::Solid => shape,
        },
        CursorShape::Bar => shape.rect([x, y, CURSOR_LINE, h], color),
        CursorShape::Underline => shape.rect([x, y + h - CURSOR_LINE, w, CURSOR_LINE], color),
        CursorShape::Hollow => around(shape),
    }
}

/// A light line of a box: the sides of the cell that it reaches, and whether its corner is round.
#[derive(Clone, Copy)]
struct BoxLines {
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    round: bool,
}

impl BoxLines {
    fn of(text: &str) -> Option<BoxLines> {
        let (sides, round) = match text {
            "─" => ("lr", false),
            "│" => ("ud", false),
            "┌" => ("dr", false),
            "┐" => ("dl", false),
            "└" => ("ur", false),
            "┘" => ("ul", false),
            "├" => ("udr", false),
            "┤" => ("udl", false),
            "┬" => ("dlr", false),
            "┴" => ("ulr", false),
            "┼" => ("udlr", false),
            "╭" => ("dr", true),
            "╮" => ("dl", true),
            "╰" => ("ur", true),
            "╯" => ("ul", true),
            _ => return None,
        };
        Some(BoxLines {
            up: sides.contains('u'),
            down: sides.contains('d'),
            left: sides.contains('l'),
            right: sides.contains('r'),
            round,
        })
    }

    fn draw(self, mut shape: Shape, [x, y, w, h]: [f32; 4], color: Color) -> Shape {
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        if self.round {
            // Straight from the upper or lower edge, then a quarter circle to the left or right one.
            let r = w / 2.0;
            let (from, bend) = if self.up {
                (y, cy - r)
            } else {
                (y + h, cy + r)
            };
            let edge = if self.left { x } else { x + w };
            let mut points = vec![[cx, from], [cx, bend]];
            for step in 1..=8 {
                let angle = step as f32 / 8.0 * std::f32::consts::FRAC_PI_2;
                let (dx, dy) = ((cx - edge) * angle.cos(), (cy - bend) * angle.sin());
                points.push([edge + dx, bend + dy]);
            }
            return shape.stroke(points, LINE, color);
        }
        // Each reaches over the middle, so that a corner has no gap.
        let half = LINE / 2.0;
        if self.up || self.down {
            let top = if self.up { y } else { cy - half };
            let bottom = if self.down { y + h } else { cy + half };
            shape = shape.rect([cx - half, top, LINE, bottom - top], color);
        }
        if self.left || self.right {
            let start = if self.left { x } else { cx - half };
            let end = if self.right { x + w } else { cx + half };
            shape = shape.rect([start, cy - half, end - start, LINE], color);
        }
        shape
    }
}

/// The parts of a block element (U+2580 to U+259F) as `[x, y, w, h]` in a cell of size 1, and how
/// much one sees of them: a shade is a full block that one can see through.
fn block(text: &str) -> Option<(&'static [[f32; 4]], f32)> {
    const UL: [f32; 4] = [0.0, 0.0, 0.5, 0.5];
    const UR: [f32; 4] = [0.5, 0.0, 0.5, 0.5];
    const LL: [f32; 4] = [0.0, 0.5, 0.5, 0.5];
    const LR: [f32; 4] = [0.5, 0.5, 0.5, 0.5];
    const FULL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
    let parts: &'static [[f32; 4]] = match text {
        "▀" => &[[0.0, 0.0, 1.0, 0.5]],
        "▁" => &[[0.0, 0.875, 1.0, 0.125]],
        "▂" => &[[0.0, 0.75, 1.0, 0.25]],
        "▃" => &[[0.0, 0.625, 1.0, 0.375]],
        "▄" => &[[0.0, 0.5, 1.0, 0.5]],
        "▅" => &[[0.0, 0.375, 1.0, 0.625]],
        "▆" => &[[0.0, 0.25, 1.0, 0.75]],
        "▇" => &[[0.0, 0.125, 1.0, 0.875]],
        "█" => &[FULL],
        "▉" => &[[0.0, 0.0, 0.875, 1.0]],
        "▊" => &[[0.0, 0.0, 0.75, 1.0]],
        "▋" => &[[0.0, 0.0, 0.625, 1.0]],
        "▌" => &[[0.0, 0.0, 0.5, 1.0]],
        "▍" => &[[0.0, 0.0, 0.375, 1.0]],
        "▎" => &[[0.0, 0.0, 0.25, 1.0]],
        "▏" => &[[0.0, 0.0, 0.125, 1.0]],
        "▐" => &[[0.5, 0.0, 0.5, 1.0]],
        "░" => return Some((&[FULL], 0.25)),
        "▒" => return Some((&[FULL], 0.5)),
        "▓" => return Some((&[FULL], 0.75)),
        "▔" => &[[0.0, 0.0, 1.0, 0.125]],
        "▕" => &[[0.875, 0.0, 0.125, 1.0]],
        "▖" => &[LL],
        "▗" => &[LR],
        "▘" => &[UL],
        "▙" => &[UL, LL, LR],
        "▚" => &[UL, LR],
        "▛" => &[UL, UR, LL],
        "▜" => &[UL, UR, LR],
        "▝" => &[UR],
        "▞" => &[UR, LL],
        "▟" => &[UR, LL, LR],
        _ => return None,
    };
    Some((parts, 1.0))
}

/// The rectangles of the block elements of a row. One that goes on where the one before it ends makes
/// that one longer, so that no seam shows between cells.
#[derive(Default)]
struct Blocks(Vec<([f32; 4], Color)>);

impl Blocks {
    fn add(&mut self, parts: &[[f32; 4]], [x, y, w, h]: [f32; 4], color: Color) {
        for [px, py, pw, ph] in parts {
            let (left, top) = (x + px * w, y + py * h);
            let (width, height) = (pw * w, ph * h);
            match self.0.last_mut() {
                Some((last, same))
                    if *same == color
                        && (last[1], last[3]) == (top, height)
                        && (last[0] + last[2] - left).abs() < 0.01 =>
                {
                    last[2] = left + width - last[0];
                }
                _ => self.0.push(([left, top, width, height], color)),
            }
        }
    }

    fn draw(self, shape: Shape) -> Shape {
        let add = |shape: Shape, (rect, color)| shape.rect(rect, color);
        self.0.into_iter().fold(shape, add)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kea_term::{Colors, Screen, View};

    const TEXT: Rgb = [200; 3];
    const BEHIND: Rgb = [10; 3];
    const RED: Rgb = [250, 0, 0];

    /// The first row after this output.
    fn drawn(output: &str, cursor: Option<Cursor>) -> GridRow {
        drawn_on(output, cursor, None)
    }

    fn drawn_on(
        output: &str,
        cursor: Option<Cursor>,
        on_named: Option<([Rgb; 16], Rgb)>,
    ) -> GridRow {
        let mut screen = Screen::new(8, 1).unwrap();
        let colors = Colors {
            text: TEXT,
            background: BEHIND,
            palette: [RED; 256],
        };
        screen.set_colors(&colors).unwrap();
        screen.write(output.as_bytes());
        let mut view = View::new().unwrap();
        view.update(&mut screen).unwrap();
        let look = Look {
            font: TextStyle::new(14.0, 400.0),
            cell: (8.0, 20.0),
            behind: BEHIND,
            block: CursorStyle::Solid,
            on_named,
        };
        let mut first = None;
        view.changed(|_, cells| first = Some(row(cells, cursor, None, &look, Shape::new())))
            .unwrap();
        first.unwrap()
    }

    fn fills(row: &GridRow) -> Vec<(u16, u16, Color)> {
        row.fills
            .iter()
            .map(|f| (f.start, f.end, f.color))
            .collect()
    }

    fn colors(row: &GridRow) -> Vec<(u32, u32, Option<Color>)> {
        (row.spans().iter().map(|s| (s.start, s.end, s.color))).collect()
    }

    #[test]
    fn each_character_stays_in_its_column() {
        let row = drawn("a漢é│b", None);
        // Two columns for the wide one. The line of a box is a shape.
        assert_eq!(row.text(), "a    b  ");
        let cells: Vec<_> = (row.cells.iter())
            .map(|c| (c.content.as_str(), c.col, c.width))
            .collect();
        assert_eq!(cells, [("漢", 1, 2), ("é", 3, 1)]);
        assert!(row.over.is_some());
    }

    #[test]
    fn colours_and_inverse_reach_the_row() {
        let row = drawn("a\x1b[31mb\x1b[7mc\x1b[m", None);
        let (text, red, behind) = (Some(rgb(TEXT)), Some(rgb(RED)), Some(rgb(BEHIND)));
        assert_eq!(
            colors(&row)[..3],
            [(0, 1, text), (1, 2, red), (2, 3, behind)]
        );
        assert_eq!(fills(&row), [(2, 3, rgb(RED))]);
    }

    #[test]
    fn text_that_one_cannot_read_on_a_named_colour_gets_another_one_in_a_light_theme() {
        const PAPER: Rgb = [255; 3];
        let ink = |output: &str| {
            let row = drawn_on(output, None, Some(([RED; 16], PAPER)));
            colors(&row)[0].2.unwrap()
        };
        // Red on red.
        assert_eq!(ink("\x1b[31;41ma"), rgb(PAPER));
        // On the ground of the pane, on a colour of the program's own, hidden, and the arrow of a prompt.
        assert_eq!(ink("\x1b[38;2;20;20;20ma"), rgb([20; 3]));
        assert_eq!(ink("\x1b[38;2;20;20;20;48;2;30;30;30ma"), rgb([20; 3]));
        assert_eq!(ink("\x1b[31;41;8ma"), rgb(RED));
        let arrow = drawn_on("\x1b[31;41m\u{e0b0}", None, Some(([RED; 16], PAPER)));
        assert_eq!(arrow.cells[0].color, rgb(RED));
    }

    #[test]
    fn a_block_cursor_covers_its_character_whole_and_leaves_it_readable() {
        let cursor = |color| {
            Some(Cursor {
                col: 1,
                shape: CursorShape::Block,
                color,
            })
        };
        let row = drawn("a漢", cursor(TEXT));
        assert_eq!(fills(&row), [(1, 3, rgb(TEXT))]);
        assert_eq!(row.cells[0].color, rgb(BEHIND));
        // On a cell that already has the colour of the cursor.
        let row = drawn("a\x1b[41mb", cursor(RED));
        assert!(colors(&row).contains(&(1, 2, Some(rgb(BEHIND)))));
    }

    #[test]
    fn full_blocks_beside_each_other_are_one_rectangle() {
        let mut blocks = Blocks::default();
        for (col, text) in ["█", "█", "█", "▀"].into_iter().enumerate() {
            let (parts, alpha) = block(text).unwrap();
            let place = [col as f32 * 8.0, 0.0, 8.0, 20.0];
            blocks.add(parts, place, rgb(TEXT).alpha(alpha));
        }
        let rects: Vec<_> = blocks.0.iter().map(|(rect, _)| *rect).collect();
        assert_eq!(rects, [[0.0, 0.0, 24.0, 20.0], [24.0, 0.0, 8.0, 10.0]]);
    }
}
