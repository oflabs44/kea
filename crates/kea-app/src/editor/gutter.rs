//! What Kea draws in the columns before the text: a shape for a diagnostic, a bar for a change of Git, and a
//! chevron for a fold, in the place of the characters that Neovim has there.
//!
//! Adapted from Kea v1 (`src/cells.rs`, `src/main.rs`, and `src/popup.rs`, see `NOTICE.md`).

use std::collections::HashMap;
use std::f32::consts::TAU;

use kea_nvim::screen::Cell;
use kea_term::Rgb;
use rune::{Color, El, LineCap, Shape, canvas};

use super::look::{Look, Mark};
use crate::draw::rgb;

/// A part of Neovim's window that is not the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Sign,
    Number,
    Fold,
    /// A mark in the text, such as for a line that does not fit into the window.
    Mark,
    /// The first line of a closed fold.
    Folded,
    /// What is wrong in a line, behind its code.
    Words(Mark),
    /// What a language server says in the middle of the code, such as a type.
    Hint,
    /// A row of a comment, which Neovim leaves free below the lines.
    Comment {
        begins: bool,
        is_gone: bool,
    },
}

impl Part {
    /// Whether it is before the text.
    pub fn is_before(part: Option<Part>) -> bool {
        matches!(part, Some(Part::Sign | Part::Number | Part::Fold))
    }
}

/// What a sign means, by its group. The one of another plugin has none, and keeps its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Diagnostic(Mark),
    Git(Change),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Changed,
    /// Lines are gone below this one.
    Removed,
}

impl Sign {
    /// `name`: of a group, such as those of gitsigns and mini.diff.
    pub fn of(name: &str) -> Option<Sign> {
        if let Some(kind) = name.strip_prefix("DiagnosticSign") {
            return Some(Sign::Diagnostic(match kind {
                "Error" => Mark::Error,
                "Warn" => Mark::Warning,
                "Info" => Mark::Information,
                "Hint" => Mark::Hint,
                _ => return None,
            }));
        }
        let begins = ["GitSignsStaged", "GitSigns", "MiniDiffSign", "Diff"];
        let kind = begins.iter().find_map(|begin| name.strip_prefix(begin));
        // Neovim's own names, to which those of a plugin can link.
        let kind = kind.or_else(|| {
            ["Added", "Changed", "Removed"]
                .into_iter()
                .find(|n| *n == name)
        })?;
        // A line that changed and has lines gone below it is `Changedelete`.
        let is = |words: &[&str]| words.iter().any(|word| kind.starts_with(word));
        Some(Sign::Git(match () {
            () if is(&["Add", "Untracked"]) => Change::Added,
            () if is(&["Change"]) => Change::Changed,
            () if is(&["Delete", "Topdelete", "Removed"]) => Change::Removed,
            () => return None,
        }))
    }
}

/// Something that Kea draws, from the left edge of a column of cells on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drawn {
    what: What,
    col: usize,
    color: Rgb,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum What {
    /// In the two cells of a sign.
    Diagnostic(Mark),
    /// In the cell before the text.
    Git(Change),
    Closed,
    Open,
}

/// A row before the text begins.
#[derive(Default)]
pub struct Gutter {
    /// The text of its first cells, where that is not what Neovim gave. Empty: Kea draws something there.
    pub texts: HashMap<usize, String>,
    pub drawn: Vec<Drawn>,
}

/// What a row has from the one above it, and from the cursor.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Line {
    /// The cursor is in this line of the file.
    pub is_this: bool,
    /// The change of the line, when it goes on from the row above.
    pub change: Option<(Change, Rgb)>,
    /// It is a closed fold of so many lines.
    pub fold: Option<u64>,
    /// It goes on from the row above.
    pub goes_on: bool,
}

/// Whether the line of the row above goes on here. Without a column of numbers nobody knows.
pub fn goes_on(cells: &[Cell], looks: &HashMap<u64, Look>) -> bool {
    let is_number = |cell: &&Cell| looks[&cell.highlight].part == Some(Part::Number);
    let mut numbers = cells.iter().filter(is_number).peekable();
    numbers.peek().is_some() && numbers.all(|cell| cell.text.trim().is_empty())
}

/// The change that Git says of a row.
pub fn change(cells: &[Cell], looks: &HashMap<u64, Look>) -> Option<(Change, Rgb)> {
    cells.iter().find_map(|cell| {
        let look = &looks[&cell.highlight];
        match (look.part?, look.sign?) {
            (_, Sign::Git(change)) => Some((change, look.color?)),
            (_, Sign::Diagnostic(_)) => None,
        }
    })
}

impl Gutter {
    pub fn read(cells: &[Cell], line: Line, looks: &HashMap<u64, Look>) -> Gutter {
        let mut gutter = Gutter::default();
        let part = |at: usize| looks[&cells[at].highlight].part;
        let mut at = 0;
        while at < cells.len() {
            let look = &looks[&cells[at].highlight];
            let color = look.color.unwrap_or_default();
            let end = match part(at) {
                None
                | Some(
                    Part::Mark | Part::Folded | Part::Words(_) | Part::Hint | Part::Comment { .. },
                ) => at + 1,
                Some(Part::Number) => {
                    let is_number = |at: &usize| part(*at) == Some(Part::Number);
                    let end = (at..cells.len()).take_while(is_number).count() + at;
                    gutter.align(&cells[at..end], at);
                    end
                }
                Some(Part::Sign) => {
                    let end = cells
                        .len()
                        .min(at + if look.sign.is_some() { 2 } else { 1 });
                    if let Some(Sign::Diagnostic(mark)) = look.sign {
                        gutter.put(What::Diagnostic(mark), at, color);
                    }
                    if look.sign.is_some() {
                        gutter.texts.extend((at..end).map(|at| (at, String::new())));
                    }
                    end
                }
                Some(Part::Fold) => {
                    let what = match cells[at].text.as_str() {
                        "+" => Some(What::Closed),
                        "-" => Some(What::Open),
                        _ => None,
                    };
                    if let Some(what) = what {
                        gutter.put(what, at, color);
                    }
                    // Its lines and numbers say how deep a fold is. The chevrons are enough.
                    gutter.texts.insert(at, String::new());
                    at + 1
                }
            };
            at = end;
        }
        let edge = (0..cells.len()).find(|at| !Part::is_before(part(*at)));
        if let (Some((change, color)), Some(edge)) = (change(cells, looks).or(line.change), edge)
            && edge > 0
        {
            gutter.put(What::Git(change), edge - 1, color);
        }
        gutter
    }

    fn put(&mut self, what: What, col: usize, color: Rgb) {
        self.drawn.push(Drawn { what, col, color });
    }

    /// Puts a number at the right end of its column. Neovim has the one of this line at the left with
    /// `relativenumber`. The last cell stays free.
    fn align(&mut self, cells: &[Cell], from: usize) {
        let digits: String = cells.iter().map(|cell| cell.text.as_str()).collect();
        let digits = digits.trim();
        if digits.is_empty() || !digits.is_ascii() || digits.len() >= cells.len() {
            return;
        }
        let aligned = format!("{digits:>width$} ", width = cells.len() - 1);
        let texts = aligned.chars().map(String::from).enumerate();
        self.texts.extend(texts.map(|(at, text)| (from + at, text)));
    }
}

impl Drawn {
    /// The column of the sign of a fault.
    pub fn fault(&self) -> Option<usize> {
        matches!(self.what, What::Diagnostic(_)).then_some(self.col)
    }

    /// `w`, `h`: the size of a cell.
    pub fn draw(&self, shape: Shape, (w, h): (f32, f32)) -> Shape {
        let color = rgb(self.color);
        let x = self.col as f32 * w;
        match self.what {
            What::Diagnostic(mark) => {
                let size = (h * 0.56).round();
                let corner = [(x + w - size / 2.0).round(), ((h - size) / 2.0).round()];
                diagnostic(shape, mark, corner, size, color)
            }
            What::Git(Change::Added | Change::Changed) => {
                shape.rect([(x + w / 2.0).round() - 3.0, 0.0, 2.0, h], color)
            }
            // Between this line and the next one, where the others were.
            What::Git(Change::Removed) => {
                let (x, a) = ((x + w / 2.0).round() - 3.0, 4.0);
                shape.fill([[x, h - 2.0 * a], [x + a, h - a], [x, h]], color)
            }
            What::Closed | What::Open => {
                let (cx, cy, a) = (x + w / 2.0, h / 2.0, w * 0.36);
                let points = match self.what {
                    What::Open => [
                        [cx - a, cy - a / 2.0],
                        [cx, cy + a / 2.0],
                        [cx + a, cy - a / 2.0],
                    ],
                    _ => [
                        [cx - a / 2.0, cy - a],
                        [cx + a / 2.0, cy],
                        [cx - a / 2.0, cy + a],
                    ],
                };
                shape.stroke_with(points, false, 1.4, LineCap::Round, color)
            }
        }
    }
}

/// The one for a note, as large as beside a line.
pub fn sign(mark: Mark, color: Rgb) -> El {
    const SIZE: f32 = 12.0;
    let shape = diagnostic(Shape::new(), mark, [0.0; 2], SIZE, rgb(color));
    canvas(shape).size(SIZE, SIZE)
}

/// A circle with a cross for an error, a triangle with a mark for a warning, a circle with an "i" for
/// information, and a small ring for a hint. They differ also for somebody who does not see the colours.
fn diagnostic(shape: Shape, mark: Mark, [x, y]: [f32; 2], size: f32, color: Color) -> Shape {
    let stroke = (size / 10.0).max(1.2);
    let at = |[px, py]: [f32; 2]| [x + px * size / 12.0, y + py * size / 12.0];
    let line = |shape: Shape, points: &[[f32; 2]]| {
        let points: Vec<_> = points.iter().copied().map(at).collect();
        shape.stroke_with(points, false, stroke, LineCap::Round, color)
    };
    let circle = |shape: Shape, r: f32| {
        let point = |n: u8| {
            let turn = f32::from(n) / 32.0 * TAU;
            at([6.0 + r * turn.cos(), 6.0 + r * turn.sin()])
        };
        let points: Vec<_> = (0..=32).map(point).collect();
        shape.stroke_with(points, true, stroke, LineCap::Round, color)
    };
    match mark {
        Mark::Error => {
            let shape = line(circle(shape, 5.25), &[[4.0, 4.0], [8.0, 8.0]]);
            line(shape, &[[8.0, 4.0], [4.0, 8.0]])
        }
        Mark::Warning => {
            let sides = [[6.0, 1.0], [11.25, 10.5], [0.75, 10.5], [6.0, 1.0]];
            let shape = line(line(shape, &sides), &[[6.0, 4.5], [6.0, 6.75]]);
            line(shape, &[[6.0, 8.6], [6.0, 8.7]])
        }
        Mark::Information => {
            let shape = line(circle(shape, 5.25), &[[6.0, 5.5], [6.0, 8.75]]);
            line(shape, &[[6.0, 3.5], [6.0, 3.6]])
        }
        Mark::Hint | Mark::Good => circle(shape, 3.0),
    }
}
