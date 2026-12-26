//! A Markdown file as a page to read, in the place of the grid of its pane. Neovim holds the text and the cursor
//! (`page.lua`), and this draws them: the marks of the Markdown stay hidden, also under the cursor.
//!
//! The place of the page is a block and how far down in it the view begins, and not a distance from the start. So text
//! that an agent writes above moves nothing, and only the blocks near the view are measured.

use std::collections::BTreeMap;
use std::ops::Range;

use kea_nvim::Value;
use kea_nvim::input::Input;
use kea_nvim::page::{Ahead, At, FileLink, Page, PageLine, Selects};
use rune::text::{Link, MeasuredLineMetrics, RichLayoutOptions, content_widths};
use rune::text::{measure_line_metrics_styled, measure_with};
use rune::{
    Color, Drag, El, Phase, Span, TextDecoration, TextHighlight, TextStyle, Tx, WheelEvent, el,
    rich, text,
};

use super::card::{letters, painted};
use super::look::Look;
use super::markdown::{Block, From, Mark, Sign, Text, read};
use crate::draw::rgb;
use crate::glide::{Ends, Glide, Step};
use crate::layout::LINE;
use crate::scrollbar::{Part, ScrollBar};
use crate::terminal::Shows;
use crate::theme::Theme;
use crate::window::Window;

/// What one notch of a wheel counts in, as the rows of an editor.
const ROW: f32 = 20.0;
/// Above the first block and below the last one. More than a row, so that the text shows whole at both ends.
const ENDS: f32 = 32.0;
/// At the sides, where the pane is narrow.
const SIDE: f32 = 16.0;
/// The cursor stays so far from the edges.
const MARGIN: f32 = 48.0;
/// For each list and each quote.
const INDENT: f32 = 24.0;
/// Around code, and between the cells of a table.
const PAD: (f32, f32) = (16.0, 12.0);
const CELL: (f32, f32) = (24.0, 8.0);
/// More lines go to Neovim before the cursor is so near to the last ones that it has.
const LEFT: usize = 30;
/// The letters of prose are wider than those that `letters` counts with.
const WIDER: f32 = 1.1;
/// The box of a task, and the dot of a list.
const BOX: f32 = 13.0;
const DOT: f32 = 5.0;
/// A longer text has no marks: to lay them out takes too long, and nobody wrote it by hand.
const LONG: usize = 32 << 10;

/// The fonts of a page. They follow the settings.
struct Fonts {
    text: TextStyle,
    heads: [TextStyle; 4],
    table: TextStyle,
    code: TextStyle,
}

impl Fonts {
    fn new(theme: &Theme) -> Fonts {
        let size = |more: f32, line: f32, from: TextStyle| {
            let style = TextStyle {
                size: from.size + more,
                ..from
            };
            style.lh((style.size * line).round())
        };
        Fonts {
            text: size(2.0, 1.6, theme.font),
            heads: [(15.0, 1.22), (8.0, 1.34), (4.0, 1.42), (2.0, 1.6)]
                .map(|(more, line)| size(more, line, theme.strong)),
            table: size(1.0, 1.5, theme.font),
            code: size(0.0, 1.55, theme.text),
        }
    }
}

/// One text of a block: all of it, or a cell of a table.
struct Cell {
    at: (f32, f32),
    width: f32,
    text: String,
    spans: Vec<Span>,
    links: Vec<(Range<usize>, String)>,
    files: Vec<(Range<usize>, String)>,
    font: TextStyle,
    lines: Vec<MeasuredLineMetrics>,
    from: From,
    /// Of the table.
    row: usize,
    is_quiet: bool,
}

/// What stands around the texts of a block.
enum Around {
    Nothing,
    /// The sign of a list, and where it ends.
    Sign(Sign, f32),
    Code(f32),
    Picture,
    Rule,
    /// Where each row begins, after the first.
    Rows(Vec<f32>),
}

pub(super) struct Laid {
    /// With what is free above it.
    pub height: f32,
    above: f32,
    width: f32,
    cells: Vec<Cell>,
    around: Around,
}

/// What has a colour behind it, by the bytes of the source, and the colour of its letters.
type Lit = (Range<usize>, Color, Option<Color>);

/// A line as one sees it: its cell, and which one there.
type Row = (usize, usize);

impl Cell {
    fn new(says: &Text, at: (f32, f32), width: f32, font: TextStyle, spans: Vec<Span>) -> Cell {
        let spans = if says.text.len() > LONG {
            Vec::new()
        } else {
            spans
        };
        let width = width.max(1.0).ceil();
        let lines = measure_line_metrics_styled(&says.text, &spans, font, Some(width), wraps());
        Cell {
            at,
            width,
            text: says.text.clone(),
            spans,
            links: says.links.clone(),
            files: says.files.clone(),
            font,
            lines,
            from: says.from.clone(),
            row: 0,
            is_quiet: false,
        }
    }

    fn height(&self) -> f32 {
        self.lines
            .last()
            .map_or(self.font.line_height, |line| line.block_max)
    }

    /// The byte of the source for one of the text.
    fn source(&self, byte: usize) -> usize {
        let nth = self.from.partition_point(|(_, at)| *at <= byte);
        let Some((from, at)) = nth.checked_sub(1).map(|nth| &self.from[nth]) else {
            return self.from.first().map_or(0, |(from, _)| from.start);
        };
        let ends = self.from.get(nth).map_or(self.text.len(), |(_, at)| *at);
        match ends - at < from.len() {
            true => from.start,
            false => (from.start + byte - at).min(from.end.max(from.start + 1) - 1),
        }
    }

    /// The byte of the text for one of the source, or for the next one that shows. `None`: it is after all of them.
    fn shown(&self, source: usize) -> Option<usize> {
        let nth = self.from.partition_point(|(from, _)| from.end <= source);
        let (from, at) = self.from.get(nth)?;
        let ends = self
            .from
            .get(nth + 1)
            .map_or(self.text.len(), |(_, at)| *at);
        let byte = at + source.saturating_sub(from.start);
        Some(
            self.text
                .floor_char_boundary(if byte < ends { byte } else { *at }),
        )
    }

    /// How far to the right a byte of the line is.
    fn x(&self, line: usize, byte: usize) -> f32 {
        let from = self.lines[line].range.start;
        let spans = self.spans.iter().filter_map(|span| {
            let (start, end) = (span.start.max(from as _), span.end.min(byte as _));
            (start < end).then(|| Span {
                start: start - from as u32,
                end: end - from as u32,
                ..span.clone()
            })
        });
        let spans: Vec<_> = spans.collect();
        measure_with(
            &self.text[from..byte.max(from)],
            &spans,
            self.font,
            None,
            RichLayoutOptions::new(),
        )
        .0
    }

    /// The letter of the line that is there.
    fn byte(&self, line: usize, x: f32) -> usize {
        let range = self.lines[line].range.clone();
        let starts: Vec<_> = self.text[range.clone()]
            .char_indices()
            .map(|(at, _)| range.start + at)
            .collect();
        let nth = starts.partition_point(|at| *at == range.start || self.x(line, *at) <= x + 0.5);
        starts.get(nth.max(1) - 1).copied().unwrap_or(range.start)
    }

    /// The line that a byte is in.
    fn line(&self, byte: usize) -> usize {
        let nth = self.lines.partition_point(|line| line.range.start <= byte);
        nth.max(1) - 1
    }

    /// How far down a line is in the block.
    fn y(&self, line: usize) -> f32 {
        self.at.1 + self.lines.get(line).map_or(0.0, |line| line.block_min)
    }

    /// The bytes of the text for a part of the source.
    fn within(&self, part: &Range<usize>) -> Option<Range<usize>> {
        let first = self.from.first()?.0.start;
        if part.end <= first {
            return None;
        }
        let start = self.shown(part.start)?;
        let end = self.shown(part.end).unwrap_or(self.text.len());
        (start < end).then_some(start..end)
    }
}

fn wraps() -> RichLayoutOptions {
    RichLayoutOptions::new().wrap_anywhere()
}

fn spans(says: &Text, font: TextStyle, theme: &Theme) -> Vec<Span> {
    let marks = says.marks.iter().filter_map(|(at, mark)| {
        let span = Span::new(at.start, at.end);
        match mark {
            Mark::Strong => Some(span.bold()),
            Mark::Slanted => Some(span.italic()),
            Mark::Code => Some(span.mono().size(font.size * 0.9)),
            Mark::Struck => None,
        }
    });
    let links = says.links.iter().chain(&says.files);
    let links = links.map(|(at, _)| Span::new(at.start, at.end).color(rgb(theme.active)));
    marks.chain(links).collect()
}

/// The widths of the columns. The widest give first, so a short word stays on one line.
fn columns(rows: &[Vec<Text>], room: f32, font: TextStyle, theme: &Theme) -> Vec<f32> {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut sizes = vec![(0.0f32, 0.0f32); count];
    for (nth, row) in rows.iter().enumerate() {
        for (says, (least, most)) in row.iter().zip(&mut sizes) {
            let mut spans = spans(says, font, theme);
            spans.extend((nth == 0).then(|| Span::new(0, says.text.len()).bold()));
            let (word, all) = content_widths(&says.text, &spans, font);
            (*least, *most) = (least.max(word), most.max(all + 1.0));
        }
    }
    let room = room - CELL.0 * count.saturating_sub(1) as f32;
    let given = |cap: f32| {
        sizes
            .iter()
            .map(move |(least, most)| most.min(cap.max(*least)))
    };
    let (mut low, mut high) = (0.0, sizes.iter().map(|(_, most)| *most).fold(0.0, f32::max));
    if given(high).sum::<f32>() > room {
        for _ in 0..20 {
            let middle = (low + high) / 2.0;
            *(if given(middle).sum::<f32>() > room {
                &mut high
            } else {
                &mut low
            }) = middle;
        }
        high = low;
    }
    let given: Vec<_> = given(high).collect();
    // Even the longest words can be too much. Then they break.
    let part = (room / given.iter().sum::<f32>()).min(1.0);
    given
        .into_iter()
        .map(|width| (width * part).max(1.0))
        .collect()
}

impl Laid {
    pub fn table(
        rows: &[Vec<Text>],
        above: f32,
        (width, wide): (f32, f32),
        font: TextStyle,
        theme: &Theme,
    ) -> Laid {
        let widths = columns(rows, wide, font, theme);
        let all = widths.iter().sum::<f32>() + CELL.0 * widths.len().saturating_sub(1) as f32;
        let (mut cells, mut lines, mut y) = (Vec::new(), Vec::new(), above);
        for (nth, row) in rows.iter().enumerate() {
            let (mut x, mut tall) = (0.0, font.line_height);
            for (says, width) in row.iter().zip(&widths) {
                let mut spans = spans(says, font, theme);
                spans.extend((nth == 0).then(|| Span::new(0, says.text.len()).bold()));
                let mut cell = Cell::new(says, (x, y + CELL.1), *width, font, spans);
                (cell.row, cell.is_quiet) = (nth, nth == 0);
                tall = tall.max(cell.height());
                x += width + CELL.0;
                cells.push(cell);
            }
            y += tall + 2.0 * CELL.1;
            lines.push(y);
        }
        lines.pop();
        Laid {
            height: y,
            above,
            width: width.max(all),
            cells,
            around: Around::Rows(lines),
        }
    }

    /// `above`: what is free there. `wide`: code and tables go on to the right until there, before their lines break.
    fn new(
        block: &Block,
        above: f32,
        (width, wide): (f32, f32),
        looks: &[Look],
        fonts: &Fonts,
        theme: &Theme,
    ) -> Laid {
        match block {
            Block::Text(says) => {
                let font = match says.level {
                    0 => fonts.text,
                    level => fonts.heads[level.min(4) - 1],
                };
                let left = (says.depth + usize::from(says.sign.is_some())) as f32 * INDENT;
                let left = left.min(width / 2.0);
                let mut cell = Cell::new(
                    says,
                    (left, above),
                    width - left,
                    font,
                    spans(says, font, theme),
                );
                cell.is_quiet = says.is_quote;
                let sign = says.sign.clone();
                Laid {
                    height: above + cell.height(),
                    above,
                    width,
                    cells: vec![cell],
                    around: sign.map_or(Around::Nothing, |sign| Around::Sign(sign, left)),
                }
            }
            Block::Code {
                text,
                marks,
                depth,
                from,
            } => {
                let left = (*depth as f32 * INDENT).min(width / 2.0);
                let says = Text {
                    text: text.clone(),
                    from: from.clone(),
                    ..Text::default()
                };
                let least = width - left - 2.0 * PAD.0;
                let most = (wide - left - 2.0 * PAD.0).max(least);
                let free = match text.len() > LONG {
                    true => most,
                    false => measure_with(text, &[], fonts.code, None, wraps()).0 + 1.0,
                };
                let room = free.clamp(least, most);
                let marks = marks
                    .iter()
                    .filter_map(|(at, look)| painted(looks.get(*look)?, at.start, at.end, theme));
                let at = (left + PAD.0, above + PAD.1);
                let cell = Cell::new(&says, at, room, fonts.code, marks.collect());
                let height = above + cell.height() + 2.0 * PAD.1;
                Laid {
                    height,
                    above,
                    width: left + room + 2.0 * PAD.0,
                    cells: vec![cell],
                    around: Around::Code(left),
                }
            }
            Block::Table(rows) => Laid::table(rows, above, (width, wide), fonts.table, theme),
            Block::Picture(says) => {
                let mut cell = Cell::new(
                    says,
                    (PAD.0, above + PAD.1),
                    width - 2.0 * PAD.0,
                    fonts.table,
                    Vec::new(),
                );
                cell.is_quiet = true;
                Laid {
                    height: above + cell.height() + 2.0 * PAD.1,
                    above,
                    width,
                    cells: vec![cell],
                    around: Around::Picture,
                }
            }
            Block::Line(at) => {
                let says = Text {
                    from: vec![(*at..at + 1, 0)],
                    ..Text::default()
                };
                let cell = Cell::new(&says, (0.0, above), width, fonts.text, Vec::new());
                Laid {
                    height: above + LINE,
                    above,
                    width,
                    cells: vec![cell],
                    around: Around::Rule,
                }
            }
        }
    }

    /// `cursor`: its byte, and how it looks.
    pub fn view(&self, lit: &[Lit], cursor: Option<(usize, bool)>, theme: &Theme) -> El {
        let (above, width) = (self.above, self.width);
        let line = |y: f32| {
            el().absolute(0.0, y)
                .size(width, LINE)
                .fill(rgb(theme.line))
        };
        let mut all = el().w(width).h(self.height);
        let quiet: Color = rgb(theme.quiet);
        let ink: Color = rgb(theme.ink);
        // On what has no letters, the cursor is a line around it.
        let around = if cursor.is_some() {
            rgb(theme.cursor)
        } else {
            rgb(theme.line)
        };
        all = match &self.around {
            Around::Nothing => all,
            Around::Rows(rows) => all.children(rows.iter().map(|y| line(*y))),
            Around::Rule => all.child(line(above).fill(around)),
            Around::Picture => {
                let frame = el().absolute(0.0, above).size(width, self.height - above);
                all.child(frame.border(LINE, around))
            }
            Around::Code(left) => {
                let back = el()
                    .absolute(*left, above)
                    .size(width - left, self.height - above);
                all.child(back.fill(rgb(theme.floats)))
            }
            Around::Sign(sign, left) => {
                let font = self.cells[0].font;
                let middle = |size: f32| above + ((font.line_height - size) / 2.0).round();
                all.child(match sign {
                    Sign::Dot => el()
                        .absolute(left - 15.0, middle(DOT))
                        .size(DOT, DOT)
                        .radius(DOT / 2.0)
                        .fill(quiet),
                    Sign::Number(number) => {
                        let number = text(format!("{number}.")).font(font).color(quiet).nowrap();
                        let place = rune::row()
                            .absolute(left - 2.0 * INDENT, above)
                            .w(2.0 * INDENT - 8.0);
                        place.justify_end().child(number)
                    }
                    Sign::Task(is_done) => {
                        let place = el().absolute(left - 20.0, middle(BOX)).size(BOX, BOX);
                        match is_done {
                            false => place.border(LINE, quiet),
                            true => {
                                let tick = text("\u{2713}")
                                    .font(font.lh(BOX))
                                    .color(rgb(theme.surface));
                                place.fill(rgb(theme.active)).center().child(tick)
                            }
                        }
                    }
                })
            }
        };
        let cells = self.cells.iter().map(|cell| {
            let mut says = rich(cell.text.clone(), cell.spans.clone())
                .font(cell.font)
                .w(cell.width);
            says = says
                .wrap_anywhere()
                .color(if cell.is_quiet { quiet } else { ink });
            let lit = lit.iter().filter_map(|(part, back, letters)| {
                let lit = TextHighlight::new(cell.within(part)?, *back)
                    .pad(0.0)
                    .radius(0.0);
                Some(letters.map_or(lit.clone(), |letters| lit.color(letters)))
            });
            let mut lit: Vec<_> = lit.collect();
            if let Some((source, is_full)) = cursor
                && let Some(at) = cell
                    .within(&(source..source + 1))
                    .map(|at| at.start)
                    .or_else(|| cell.is_empty_line(source))
            {
                let own = cell.text[at..].chars().next().filter(|c| *c != '\n');
                let color: Color = rgb(theme.cursor);
                lit.push(match own {
                    Some(own) => {
                        let back = if is_full { color } else { Color::TRANSPARENT };
                        let letter = TextHighlight::new(at..at + own.len_utf8(), back)
                            .pad(0.0)
                            .radius(0.0);
                        if is_full {
                            letter.color(rgb(theme.surface))
                        } else {
                            letter.ring(color, LINE)
                        }
                    }
                    None => TextHighlight::caret(at, color).caret_width(cell.font.size * 0.5),
                });
            }
            says = says.text_highlights(lit);
            for (at, _) in cell.links.iter().chain(&cell.files) {
                let below = TextDecoration::underline(at.clone()).color(rgb(theme.active));
                says = says.text_decoration(below);
            }
            // Rune keeps the click on these for itself. One on a link to a file is `Button::Clicked`.
            for (at, url) in &cell.links {
                says = says.link(Link::new(at.clone(), url.clone()).help(url.clone()));
            }
            let says = says.on_link(|s: &mut Window, url, tx: &mut Tx| s.open_link(url, tx));
            el().absolute(cell.at.0, cell.at.1).child(says)
        });
        all.children(cells)
    }

    /// The lines of the page in it, from the top. In a table, those of the column that is there.
    fn rows(&self, x: f32) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut cells = self.cells.iter().enumerate().peekable();
        while let Some((mut own, first)) = cells.next() {
            while let Some((nth, cell)) = cells.next_if(|(_, cell)| cell.row == first.row) {
                if cell.at.0 <= x + 1.0 {
                    own = nth;
                }
            }
            rows.extend((0..self.cells[own].lines.len().max(1)).map(|line| (own, line)));
        }
        rows
    }

    /// The cell and the byte of its text where a byte of the source shows, or the nearest one after it.
    fn find(&self, source: usize) -> (usize, usize) {
        let found = self
            .cells
            .iter()
            .enumerate()
            .find_map(|(nth, cell)| Some((nth, cell.shown(source)?)));
        found.unwrap_or_else(|| {
            let last = self.cells.len() - 1;
            let text = &self.cells[last].text;
            (
                last,
                text.char_indices().next_back().map_or(0, |(at, _)| at),
            )
        })
    }
}

impl Cell {
    /// An empty line of code has no letter for the cursor, only its end.
    fn is_empty_line(&self, source: usize) -> Option<usize> {
        let at = self.shown(source)?;
        (self.text.as_bytes().get(at) == Some(&b'\n')).then_some(at)
    }
}

/// The page of one pane.
pub struct Reading {
    window: u64,
    /// Which page of this window it is.
    began: u64,
    tick: u64,
    source: String,
    /// Where each line begins.
    starts: Vec<usize>,
    blocks: Vec<Block>,
    /// Where each block begins in the source.
    begins: Vec<usize>,
    looks: Vec<Look>,
    /// What the colours are of: the text, and how many there are.
    coloured: (u64, usize),
    at: At,
    cursor: usize,
    /// Where the cursor was before, until the page went with it.
    was: Option<usize>,
    found: Vec<Range<usize>>,
    laid: BTreeMap<usize, Laid>,
    size: (f32, f32),
    /// The column of the text: where it begins, and how wide it is.
    column: (f32, f32),
    top: Top,
    /// How far the page can go up and down, as far as the view knows.
    free: (f32, f32),
    /// Where the cursor wants to be from the left, while one goes by lines.
    goal: f32,
    ahead: Option<Ahead>,
    glide: Glide<()>,
    /// The wheel moved the page, and the cursor did not follow yet.
    is_wheeled: bool,
    button: Button,
    bar: ScrollBar,
}

/// The left button, and where the view still has to put the cursor.
#[derive(Clone, Copy)]
enum Button {
    Up,
    Down((f32, f32)),
    /// Since this place.
    Held((f32, f32)),
    Selects(Option<(f32, f32)>),
    /// It went up where it came down. A link there opens.
    Clicked((f32, f32)),
}

/// Where the view begins.
#[derive(Clone, Copy, PartialEq)]
enum Top {
    /// The cursor goes into this row of the pane first.
    Row(usize),
    Block(usize, f32),
}

fn begin(block: &Block) -> Option<usize> {
    let from = match block {
        Block::Text(says) | Block::Picture(says) => &says.from,
        Block::Code { from, .. } => from,
        Block::Table(rows) => {
            &rows
                .iter()
                .flatten()
                .find(|cell| !cell.from.is_empty())?
                .from
        }
        Block::Line(at) => return Some(*at),
    };
    from.first().map(|(from, _)| from.start)
}

/// What is free above a block.
fn gap(before: Option<&Block>, block: &Block) -> f32 {
    let Some(before) = before else { return ENDS };
    let is_item =
        |block: &Block| matches!(block, Block::Text(says) if says.sign.is_some() || says.depth > 0);
    match (before, block) {
        (_, Block::Text(Text { level: 1 | 2, .. })) => 40.0,
        (_, Block::Text(Text { level: 3, .. })) => 28.0,
        (_, Block::Text(Text { level: 4.., .. })) => 22.0,
        (Block::Text(Text { level: 1, .. }), _) => 14.0,
        (Block::Text(Text { level: 1.., .. }), _) => 10.0,
        (_, Block::Line(_)) | (Block::Line(_), _) => 28.0,
        (Block::Text(_), Block::Text(_)) if is_item(before) && is_item(block) => 6.0,
        (Block::Text(_), Block::Text(_)) => 14.0,
        _ => 18.0,
    }
}

impl Reading {
    /// Takes what is new of the page in this window.
    pub fn take(before: Option<Reading>, window: u64, page: &Page, theme: &Theme) -> Reading {
        let before =
            before.filter(|before| (before.window, before.began) == (window, page.began()));
        let mut own = before.unwrap_or_else(|| Reading::new(window, page));
        if own.tick != page.tick || own.starts.is_empty() {
            own.reads(page);
        }
        if let Some(colours) = page.colours()
            && own.coloured != (page.tick, colours.marks.len())
        {
            own.coloured = (page.tick, colours.marks.len());
            own.looks = colours
                .highlights
                .iter()
                .map(|one| Look::named(one, theme))
                .collect();
            own.blocks = read(&own.source, &colours.marks);
            own.laid.clear();
        }
        let at = page.at();
        let cursor = own.byte(at.line, at.byte);
        if own.cursor != cursor {
            own.was = Some(own.cursor);
            own.cursor = cursor;
        }
        own.at = at;
        let found = page.found().into_iter();
        own.found = found
            .map(|[line, byte, len]| own.byte(line, byte)..own.byte(line, byte + len))
            .collect();
        own
    }

    fn new(window: u64, page: &Page) -> Reading {
        Reading {
            window,
            began: page.began(),
            tick: 0,
            source: String::new(),
            starts: Vec::new(),
            blocks: Vec::new(),
            begins: Vec::new(),
            looks: Vec::new(),
            coloured: (0, 0),
            at: At::default(),
            cursor: 0,
            was: None,
            found: Vec::new(),
            laid: BTreeMap::new(),
            size: (0.0, 0.0),
            column: (0.0, 0.0),
            top: Top::Row(page.from()),
            free: (0.0, 0.0),
            goal: 0.0,
            ahead: None,
            glide: Glide::default(),
            is_wheeled: false,
            button: Button::Up,
            bar: ScrollBar::default(),
        }
    }

    fn reads(&mut self, page: &Page) {
        let mut source = page.lines.join("\n");
        source.push('\n');
        let old = std::mem::replace(&mut self.source, source);
        let same = |a: &mut dyn Iterator<Item = (u8, u8)>| a.take_while(|(a, b)| a == b).count();
        let before = same(&mut old.bytes().zip(self.source.bytes()));
        let after = same(&mut old.bytes().rev().zip(self.source.bytes().rev()));
        let after = after.min(old.len().min(self.source.len()) - before);
        // Between the first and the last change, the same line is the nearest one with the same words.
        let lines: Vec<_> = self.source.split('\n').collect();
        let now = |at: usize| {
            if at < before {
                return at;
            } else if at >= old.len() - after {
                return at + self.source.len() - old.len();
            }
            let start = old[..at].rfind('\n').map_or(0, |end| end + 1);
            let byte = at - start;
            let own = old[start..].split('\n').next();
            let nth = old[..start].matches('\n').count();
            let same = (0..lines.len()).filter(|nth| Some(lines[*nth]) == own);
            let nth = same.min_by_key(|one| one.abs_diff(nth)).unwrap_or(nth);
            let start: usize = lines.iter().take(nth).map(|line| line.len() + 1).sum();
            self.source
                .floor_char_boundary((start + byte).min(self.source.len()))
        };
        let top = match self.top {
            Top::Block(nth, y) => self.begins.get(nth).map(|at| (now(*at), y)),
            Top::Row(_) => None,
        };
        self.cursor = now(self.cursor);
        self.was = None;
        self.tick = page.tick;
        self.starts = [0]
            .into_iter()
            .chain(self.source.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        let mut blocks = read(&self.source, &[]);
        // Code that is still the same keeps its colours until the new ones come.
        let old = self.blocks.iter().filter_map(|block| match block {
            Block::Code { text, marks, .. } => Some((&text[..], marks)),
            _ => None,
        });
        let old: BTreeMap<_, _> = old.collect();
        for block in &mut blocks {
            if let Block::Code { text, marks, .. } = block
                && let Some(had) = old.get(&text[..])
            {
                marks.clone_from(had);
            }
        }
        self.blocks = blocks;
        let mut last = 0;
        self.begins = (self.blocks.iter())
            .map(|block| {
                last = begin(block).unwrap_or(last);
                last
            })
            .collect();
        self.laid.clear();
        self.ahead = None;
        if let Some((at, y)) = top {
            self.top = Top::Block(self.block(at), y);
        }
    }

    fn byte(&self, line: usize, byte: usize) -> usize {
        self.starts.get(line).map_or(self.source.len(), |start| {
            (start + byte).min(self.source.len())
        })
    }

    fn place(&self, source: usize) -> (usize, usize) {
        let line = self.starts.partition_point(|start| *start <= source).max(1) - 1;
        (line, source - self.starts[line])
    }

    /// The block that has this byte, or the last one before it.
    fn block(&self, source: usize) -> usize {
        self.begins.partition_point(|begin| *begin <= source).max(1) - 1
    }

    fn laid(&mut self, nth: usize, fonts: &Fonts, theme: &Theme) -> &Laid {
        let block = &self.blocks[nth];
        let above = gap(nth.checked_sub(1).map(|before| &self.blocks[before]), block);
        let wide = self.size.0 - self.column.0 - SIDE;
        let (width, looks) = ((self.column.1, wide), &self.looks);
        (self.laid.entry(nth))
            .or_insert_with(|| Laid::new(block, above, width, looks, fonts, theme))
    }

    /// How far below the top of the view a block begins. `None`: too far to look.
    fn distance(&mut self, to: usize, fonts: &Fonts, theme: &Theme) -> Option<f32> {
        let Top::Block(top, y) = self.top else {
            return None;
        };
        let mut far = 0.0;
        for nth in to.min(top)..to.max(top) {
            far += self.laid(nth, fonts, theme).height;
            if far > 2.0 * self.size.1 {
                return None;
            }
        }
        Some(if to < top { -far - y } else { far - y })
    }

    /// Where the line with this byte begins and ends in the view.
    fn line_at(&mut self, source: usize, fonts: &Fonts, theme: &Theme) -> Option<(f32, f32)> {
        let nth = self.block(source);
        let from = self.distance(nth, fonts, theme)?;
        let laid = self.laid(nth, fonts, theme);
        let (cell, byte) = laid.find(source);
        let cell = &laid.cells[cell];
        let y = from + cell.y(cell.line(byte));
        Some((y, y + cell.font.line_height))
    }

    /// Moves the view, and not over the ends of the page.
    fn shift(&mut self, by: f32, fonts: &Fonts, theme: &Theme) {
        let Top::Block(mut nth, y) = self.top else {
            return;
        };
        let mut y = y + by;
        while y < 0.0 && nth > 0 {
            nth -= 1;
            y += self.laid(nth, fonts, theme).height;
        }
        while nth + 1 < self.blocks.len() && y >= self.laid(nth, fonts, theme).height {
            y -= self.laid(nth, fonts, theme).height;
            nth += 1;
        }
        self.top = Top::Block(nth, y.max(0.0));
        self.free = (0.0, 0.0);
        let height = self.size.1;
        let mut below = ENDS - y.max(0.0);
        for next in nth..self.blocks.len() {
            below += self.laid(next, fonts, theme).height;
            if below > 2.0 * height {
                break;
            }
        }
        let mut above = y.max(0.0);
        for before in (0..nth).rev() {
            above += self.laid(before, fonts, theme).height;
            if above > height {
                break;
            }
        }
        self.free = (above, (below - height).max(0.0));
        let over = height - below;
        if over > 0.5 && above > 0.0 {
            self.shift(-over.min(above), fonts, theme);
        }
    }

    /// The page goes with the cursor.
    fn follow(&mut self, fonts: &Fonts, theme: &Theme) {
        let height = self.size.1;
        let margin = MARGIN.min(height / 4.0);
        if let Top::Row(row) = self.top {
            self.top = Top::Block(self.block(self.cursor), 0.0);
            let y = self
                .line_at(self.cursor, fonts, theme)
                .map_or(0.0, |(y, _)| y);
            let row = row as f32 * theme.text.line_height;
            self.shift(
                y - row.clamp(margin, (height - 2.0 * margin).max(margin)),
                fonts,
                theme,
            );
        }
        let Some(was) = self.was.take() else { return };
        let mut line = self.line_at(self.cursor, fonts, theme);
        if self.at.jumps
            && let (Some((to, _)), Some((from, _))) = (line, self.line_at(was, fonts, theme))
        {
            self.shift(to - from, fonts, theme);
            line = self.line_at(self.cursor, fonts, theme);
        }
        match line {
            Some((top, end)) if top > -height && end < 2.0 * height => {
                let by = (top - margin).min(0.0) + (end + margin - height).max(0.0);
                if by != 0.0 {
                    self.shift(by, fonts, theme);
                }
            }
            // So far away, one looks for it in the middle.
            _ => {
                self.top = Top::Block(self.block(self.cursor), 0.0);
                let y = self
                    .line_at(self.cursor, fonts, theme)
                    .map_or(0.0, |(y, _)| y);
                self.shift(y - height / 2.0, fonts, theme);
            }
        }
    }

    /// The lines of the page from two views above the cursor to two below it, and what shows there.
    fn look_ahead(&mut self, fonts: &Fonts, theme: &Theme) -> Ahead {
        let (own, far) = (
            self.block(self.cursor),
            (2.0 * self.size.1).max(LEFT as f32 * 2.0 * ROW),
        );
        let (mut first, mut last) = (own, own);
        let (mut above, mut below) = (0.0, self.laid(own, fonts, theme).height);
        while first > 0 && above < far {
            first -= 1;
            above += self.laid(first, fonts, theme).height;
        }
        while last + 1 < self.blocks.len() && below < far {
            last += 1;
            below += self.laid(last, fonts, theme).height;
        }
        let mut y = self.distance(own, fonts, theme).unwrap_or(0.0) - above;
        let (mut lines, mut shown, mut files) = (Vec::new(), Vec::new(), Vec::new());
        for nth in first..=last {
            let laid = &self.laid[&nth];
            for (cell, line) in laid.rows(self.goal) {
                let cell = &laid.cells[cell];
                let (start, to) = match cell.lines.get(line) {
                    Some(own) => (own.range.start, cell.byte(line, self.goal - cell.at.0)),
                    None => (0, 0),
                };
                let [starts, to] = [start, to].map(|at| self.place(cell.source(at)));
                lines.push(PageLine {
                    starts,
                    to,
                    y: y + cell.y(line),
                });
            }
            for cell in &laid.cells {
                for (at, path) in &cell.files {
                    let [starts, ends] =
                        [at.start, at.end - 1].map(|at| self.place(cell.source(at)));
                    files.push(FileLink {
                        starts,
                        ends,
                        path: path.clone(),
                    });
                }
                for (nth, (from, at)) in cell.from.iter().enumerate() {
                    let ends = cell
                        .from
                        .get(nth + 1)
                        .map_or(cell.text.len(), |(_, at)| *at);
                    let is_whole =
                        ends.max(*at + 1) - at >= from.len() || nth + 1 == cell.from.len();
                    let end = if is_whole { from.end } else { from.start + 1 };
                    let (line, byte) = self.place(from.start);
                    shown.push((line, byte..byte + end - from.start));
                }
            }
            y += laid.height;
        }
        shown.sort_by_key(|(line, at)| (*line, at.start));
        let (mut has_start, mut has_end) = (first == 0, last + 1 == self.blocks.len());
        // One block can be a whole file, so only what is near goes out.
        let at = self.place(self.cursor);
        let here = lines.iter().rfind(|line| line.starts <= at);
        let near = here.map_or(0.0, |line| line.y);
        let is_near = |line: &PageLine| (line.y - near).abs() <= far;
        has_start &= lines.first().is_none_or(is_near);
        has_end &= lines.last().is_none_or(is_near);
        lines.retain(is_near);
        let (first, last) = match (has_start, lines.first(), has_end, lines.last()) {
            (_, None, ..) | (.., None) => ((0, 0), (0, 0)),
            (has_start, Some(first), has_end, Some(last)) => (
                if has_start { (0, 0) } else { first.starts },
                if has_end {
                    (self.starts.len(), 0)
                } else {
                    last.starts
                },
            ),
        };
        files.retain(|link| first <= link.ends && link.starts <= last);
        shown.retain(|(line, at)| first <= (*line, at.end) && (*line, at.start) <= last);
        Ahead {
            tick: self.tick,
            half: self.size.1 / 2.0,
            has_start,
            has_end,
            first: first.0,
            last: last.0,
            lines,
            shown,
            files,
        }
    }

    /// What Neovim must hear before the next key, if anything.
    fn tells(&mut self, fonts: &Fonts, theme: &Theme) -> Option<Vec<Value>> {
        let place = self.place(self.cursor);
        let ahead = self.ahead.as_ref();
        let on = ahead
            .and_then(|ahead| Some((ahead, ahead.lines.iter().position(|line| line.to == place)?)));
        match on {
            Some((ahead, nth))
                if (nth >= LEFT || ahead.has_start)
                    && (nth + LEFT < ahead.lines.len() || ahead.has_end) =>
            {
                return None;
            }
            Some(_) => {}
            None => {
                let (nth, cursor) = (self.block(self.cursor), self.cursor);
                let laid = self.laid(nth, fonts, theme);
                let (cell, byte) = laid.find(cursor);
                let cell = &laid.cells[cell];
                let x = if cell.lines.is_empty() {
                    0.0
                } else {
                    cell.x(cell.line(byte), byte)
                };
                self.goal = cell.at.0 + x;
            }
        }
        let ahead = self.look_ahead(fonts, theme);
        let args = ahead.args(self.window);
        self.ahead = Some(ahead);
        Some(args)
    }

    /// The page in a pane of this size, and what Neovim must hear: what is ahead, and where the cursor goes.
    pub fn view(&mut self, size: (f32, f32), shows: &Shows) -> (El, Vec<Input>) {
        let theme = shows.theme;
        let fonts = Fonts::new(theme);
        let all = el().w_full().h_full().clip_x().clip_y();
        if self.blocks.is_empty() {
            let says = text("There is nothing to read in this file yet.")
                .font(theme.font)
                .color(rgb(theme.quiet));
            return (all.center().child(says), Vec::new());
        }
        if self.size != size {
            self.size = size;
            let width = (size.0 - 2.0 * SIDE)
                .min(letters(fonts.text) * WIDER)
                .max(1.0)
                .floor();
            self.column = (((size.0 - width) / 2.0).floor(), width);
            self.laid.clear();
            self.ahead = None;
        }
        let before = self.top;
        self.follow(&fonts, theme);
        self.shift(0.0, &fonts, theme);
        let Top::Block(top, y) = self.top else {
            return (all, Vec::new());
        };
        let mut goes = None;
        if self.is_wheeled && self.glide.rests() {
            self.is_wheeled = false;
            goes = self.goes_along(&fonts, theme);
        }
        let mut follows = None;
        if let Button::Down(at) | Button::Selects(Some(at)) | Button::Clicked(at) = self.button {
            let (to, is_on) = self.point(at.0 - self.column.0, at.1, &fonts, theme);
            let selects = matches!(self.button, Button::Selects(_));
            goes = Some(self.goes_to(to, Some(selects)));
            self.button = match self.button {
                Button::Selects(_) => Button::Selects(None),
                Button::Clicked(_) => {
                    let (line, byte) = self.place(to);
                    let at = [self.window, line as u64, byte as u64].map(Value::from);
                    follows = is_on.then(|| Input::Follow(at.to_vec()));
                    Button::Up
                }
                _ => Button::Held(at),
            };
        }
        let ahead = self.tells(&fonts, theme);
        if self.top != before || !self.glide.rests() {
            let (last, _) = self.point(0.0, size.1, &fonts, theme);
            let [from, to] = [self.begins[top], last].map(|at| self.place(at).0 as u64);
            let part = Part {
                before: from,
                shown: to.saturating_sub(from) + 1,
                all: self.starts.len() as u64,
            };
            self.bar.moved(part, size.1, 0.0);
        }

        let lit = self.lit(theme);
        let has_cursor = shows.is_lit || !shows.has_keys;
        let cursor = has_cursor.then_some((self.cursor, shows.has_keys));
        let own = self.block(self.cursor);
        // The text is up to some rows behind while the wheel moves it.
        let spare = if self.glide.rests() { 0.0 } else { 10.0 * ROW };
        let (mut nth, mut at) = (top, -y);
        while nth > 0 && at > -spare {
            nth -= 1;
            at -= self.laid(nth, &fonts, theme).height;
        }
        let from = self.glide.around().0 as f32 * ROW;
        let mut blocks = Vec::new();
        while nth < self.blocks.len() && at < size.1 + spare {
            let laid = self.laid(nth, &fonts, theme);
            let block = laid.view(&lit, cursor.filter(|_| nth == own), theme);
            at += laid.height;
            let place = from + at - laid.height;
            blocks.push(
                el().absolute(self.column.0, place)
                    .child(block)
                    .key(format!("block-{nth}")),
            );
            nth += 1;
        }
        // Only what is near stays measured.
        let (first, last) = (top.saturating_sub(400), top + 400);
        self.laid.retain(|nth, _| (first..last).contains(nth));
        let layer = el()
            .w_full()
            .h_full()
            .live_offset(self.glide.offset())
            .children(blocks);
        let all = all
            .child(layer)
            .child(self.bar.view(0.0, shows.is_calm, theme));
        // The place of the lines is known before a link in them is followed.
        let tells = [goes.map(Input::Place), ahead.map(Input::Ahead), follows];
        (all, tells.into_iter().flatten().collect())
    }

    /// The selection and the matches of the search, by the bytes of the source.
    fn lit(&self, theme: &Theme) -> Vec<Lit> {
        let found = self.found.iter().filter_map(|at| {
            let is_this = at.contains(&self.cursor);
            let look = Look::of_group(if is_this { "CurSearch" } else { "Search" }, theme);
            Some((at.clone(), rgb(look.background?), look.color.map(rgb)))
        });
        let mut lit: Vec<_> = found.collect();
        let other = self.byte(self.at.other.0, self.at.other.1);
        let (from, to) = (self.cursor.min(other), self.cursor.max(other));
        let selected = match self.at.selects {
            Selects::Nothing => None,
            Selects::Letters => {
                let last = self.source.get(to..).and_then(|rest| rest.chars().next());
                Some(from..to + last.map_or(0, char::len_utf8))
            }
            Selects::Lines => {
                Some(self.byte(self.place(from).0, 0)..self.byte(self.place(to).0 + 1, 0))
            }
        };
        lit.extend(selected.map(|at| (at, rgb(theme.selected), None)));
        lit
    }

    /// The byte of the source at a place of the column.
    fn point(&mut self, x: f32, y: f32, fonts: &Fonts, theme: &Theme) -> (usize, bool) {
        let Top::Block(mut nth, from) = self.top else {
            return (self.cursor, false);
        };
        let mut at = -from;
        while nth + 1 < self.blocks.len() && at + self.laid(nth, fonts, theme).height <= y {
            at += self.laid(nth, fonts, theme).height;
            nth += 1;
        }
        let laid = self.laid(nth, fonts, theme);
        let rows = laid.rows(x);
        let line = |(cell, line): &Row| at + laid.cells[*cell].y(*line);
        let row = rows[rows.partition_point(|row| line(row) <= y).max(1) - 1];
        let (y, cell, line) = (y - line(&row), &laid.cells[row.0], row.1);
        if cell.lines.is_empty() {
            return (cell.source(0), false);
        }
        let (x, size) = (x - cell.at.0, cell.font.size);
        let byte = cell.byte(line, x);
        let is_on = (x - cell.x(line, byte)).abs() < size && (0.0..=1.5 * size).contains(&y);
        (cell.source(byte), is_on)
    }

    fn goes_to(&self, source: usize, selects: Option<bool>) -> Vec<Value> {
        let (line, byte) = self.place(source);
        let selects = selects.map_or(Value::Nil, Value::from);
        vec![
            self.window.into(),
            (line as u64).into(),
            (byte as u64).into(),
            selects,
        ]
    }

    /// Where the cursor goes when the wheel took the page away from it: the nearest line that shows, as in an editor.
    fn goes_along(&mut self, fonts: &Fonts, theme: &Theme) -> Option<Vec<Value>> {
        let height = self.size.1;
        let margin = MARGIN.min(height / 4.0);
        let line = self.line_at(self.cursor, fonts, theme);
        let y = match line {
            Some((top, end)) if top >= 0.0 && end <= height => return None,
            Some((top, _)) if top >= 0.0 => height - margin,
            Some(_) => margin,
            None if self.block(self.cursor) as f32 > self.block_at_top() => height - margin,
            None => margin,
        };
        let (to, _) = self.point(self.goal, y, fonts, theme);
        Some(self.goes_to(to, None))
    }

    /// The look is another one. The page stays where it is.
    pub fn renew(&mut self) {
        (self.size, self.coloured) = ((0.0, 0.0), (0, 0));
    }

    fn block_at_top(&self) -> f32 {
        match self.top {
            Top::Block(nth, _) => nth as f32,
            Top::Row(_) => 0.0,
        }
    }

    /// The left button. The view finds what is there.
    pub fn press(&mut self, drag: &Drag) {
        let at = (drag.x, drag.y);
        self.button = match (drag.phase, self.button) {
            (Phase::Down, _) => Button::Down(at),
            // A hand that shakes selects nothing.
            (Phase::Move, Button::Held(from)) if (at.0 - from.0).hypot(at.1 - from.1) < 4.0 => {
                return;
            }
            (Phase::Move, Button::Held(_) | Button::Selects(_)) => Button::Selects(Some(at)),
            (Phase::Up, Button::Down(at) | Button::Held(at)) => Button::Clicked(at),
            (Phase::Up, _) => Button::Up,
            _ => return,
        };
    }

    pub fn wheel(&mut self, event: &WheelEvent, is_calm: bool, now: f64) -> Step {
        self.glide.moved(event, ROW, is_calm, now);
        self.is_wheeled = true;
        self.step(now)
    }

    /// Moves the page on, for this frame.
    pub fn step(&mut self, now: f64) -> Step {
        if self.glide.rests() {
            return Step::default();
        }
        let before = self.scroll(now);
        let mut step = self.glide.step(now);
        let after = self.scroll(now);
        // At its end, the cursor goes along.
        step.changed |= before || after || self.glide.rests();
        step
    }

    fn scroll(&mut self, now: f64) -> bool {
        let asked = self.glide.asks(now, 1000);
        let (up, down) = self.free;
        let rows = asked.clamp(-((up / ROW) as i64), (down / ROW).ceil() as i64);
        if rows != 0
            && let Top::Block(_, y) = &mut self.top
        {
            // The view brings it into the right block.
            *y += rows as f32 * ROW;
            self.free = (up + rows as f32 * ROW, down - rows as f32 * ROW);
            self.glide.scrolled(rows, Vec::new(), true, now);
        }
        self.glide.shows(Ends {
            top: self.free.0 < ROW,
            bottom: self.free.1 <= 0.0,
        });
        if rows != asked {
            self.glide.ended(now);
        }
        rows != 0
    }

    /// A key ends what is left of a gesture. The page stays as one sees it.
    pub fn stop(&mut self) {
        if let Top::Block(_, y) = &mut self.top {
            *y -= self.glide.behind() as f32 * ROW;
        }
        self.glide.land();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "# A *b* c\n\nWords with `code`, a &amp; and\nmore.\n\n| a | b |\n|---|---|\n| c | d d d |\n\n```\nx\n\ny\n```\n";

    fn cells(width: f32) -> Vec<Laid> {
        let theme = Theme::default();
        let fonts = Fonts::new(&theme);
        let blocks = read(SOURCE, &[]);
        let laid = blocks
            .iter()
            .map(|block| Laid::new(block, 0.0, (width, width), &[], &fonts, &theme));
        laid.collect()
    }

    #[test]
    fn each_letter_that_shows_is_at_its_byte_of_the_source_and_back() {
        for cell in cells(300.0).iter().flat_map(|laid| &laid.cells) {
            for (from, at) in &cell.from {
                if cell.text[*at..].starts_with(&SOURCE[from.clone()]) {
                    for (nth, _) in SOURCE[from.clone()].char_indices() {
                        assert_eq!(
                            cell.shown(from.start + nth),
                            Some(at + nth),
                            "{:?}",
                            cell.text
                        );
                        assert_eq!(cell.source(at + nth), from.start + nth, "{:?}", cell.text);
                    }
                }
            }
        }
        let amp = SOURCE.find("&amp;").unwrap();
        let text = &cells(300.0)[1].cells[0];
        let shown = text.shown(amp).unwrap();
        assert_eq!((&text.text[shown..=shown], text.source(shown)), ("&", amp));
    }

    #[test]
    fn a_line_of_the_page_finds_the_letter_under_a_place_and_an_empty_line_of_code_is_one() {
        let laid = cells(120.0);
        let text = &laid[1].cells[0];
        assert!(text.lines.len() > 1, "{:?}", text.lines);
        for line in 0..text.lines.len() {
            let range = text.lines[line].range.clone();
            for (nth, c) in text.text[range.clone()].char_indices() {
                let x = text.x(line, range.start + nth);
                assert_eq!(text.byte(line, x + 1.0), range.start + nth, "{c}");
            }
        }
        let code = laid.last().unwrap();
        let rows = code.rows(0.0).into_iter();
        let rows: Vec<_> = rows
            .map(|(cell, line)| code.cells[cell].source(code.cells[cell].lines[line].range.start))
            .collect();
        let x = SOURCE.find("x\n").unwrap();
        assert_eq!(rows, [x, x + 2, x + 3]);
    }

    #[test]
    fn a_file_that_nobody_wrote_by_hand_is_laid_out_at_once() {
        let began = std::time::Instant::now();
        let theme = Theme::default();
        let fonts = Fonts::new(&theme);
        for source in [
            "*a* ".repeat(50_000),
            "`x".repeat(100_000),
            "> ".repeat(5000) + "a",
            "[".repeat(100_000),
        ] {
            for block in read(&source, &[]) {
                Laid::new(&block, 0.0, (500.0, 800.0), &[], &fonts, &theme);
            }
        }
        assert!(began.elapsed().as_secs() < 10, "{:?}", began.elapsed());
    }
}
