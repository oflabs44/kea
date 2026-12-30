//! A Markdown file as a page to read, in the place of the grid of its pane. Neovim holds the text and the cursor
//! (`page.lua`), and this draws them: the marks of the Markdown stay hidden, also under the cursor.
//!
//! The place of the page is a block and how far down in it the view begins, and not a distance from the start. So text
//! that an agent writes above moves nothing, and only the blocks near the view are measured.

use std::collections::BTreeMap;
use std::ops::Range;

use kea_client::theme::Behind;
use kea_nvim::Value;
use kea_nvim::input::{Input, OfPage};
use kea_nvim::page::{Ahead, At, Commented, Page, PageLine, Selects};
use rune::text::{Link, MeasuredLineMetrics, RichLayoutOptions, content_widths};
use rune::text::{measure_line_metrics_styled, measure_with};
use rune::{
    Color, Drag, El, Phase, Span, TextDecoration, TextHighlight, TextStyle, Tx, WheelEvent, el,
    rich, text,
};

use super::card::{item, letters, painted};
use super::code;
use super::look::Look;
use super::markdown::{Block, From, Mark, Sign, Text, read, read_message};
use crate::comment;
use crate::draw::rgb;
use crate::glide::{Ends, Glide, Step};
use crate::ground;
use crate::layout::{INNER, LINE, Rect, round};
use crate::links::{self, Base};
use crate::scrollbar::{Part, ScrollBar};
use crate::terminal::Shows;
use crate::theme::size::{CHAPTER, HEAD, NAME, PAGE, TITLE};
use crate::theme::{CODE, Theme};
use crate::window::Window;

/// Above a comment.
const BESIDE: f32 = 6.0;
/// What one notch of a wheel counts in, as the rows of an editor.
const ROW: f32 = 20.0;
/// Above the first block and below the last one. More than a row, so that the text shows whole at both ends.
const ENDS: f32 = 32.0;
/// At the sides, where the pane is narrow.
const SIDE: f32 = INNER;
/// The cursor stays so far from the edges.
const MARGIN: f32 = 48.0;
/// For each list and each quote.
const INDENT: f32 = 24.0;
/// Around code, and between the cells of a table.
const PAD: (f32, f32) = (16.0, 12.0);
const CELL: (f32, f32) = (24.0, 8.0);
/// More lines go to Neovim before the cursor is so near to the last ones that it has.
const LEFT: usize = 30;
/// So many go, on each side of the cursor.
const MOST: usize = 90;
/// The letters of prose are wider than those that `letters` counts with.
const WIDER: f32 = 1.1;
/// A longer text has no marks: to lay them out takes too long, and nobody wrote it by hand.
const LONG: usize = 32 << 10;

/// The fonts and the colours of a page. They follow the settings.
struct Fonts {
    theme: Theme,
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
            theme: theme.clone(),
            text: size(TITLE, 1.6, theme.font),
            heads: [(PAGE, 1.22), (CHAPTER, 1.34), (HEAD, 1.42), (TITLE, 1.6)]
                .map(|(more, line)| size(more, line, theme.strong)),
            table: size(NAME, 1.5, theme.font),
            code: size(0.0, 1.55, theme.text),
        }
    }
}

/// A message as Markdown, such as a report: whole, without a cursor, and each line stays a line. Its words are as large
/// as those of a page, and its headings smaller. A link to a file is only text there, but for one who holds the key of
/// a link. `links`: while they do.
pub fn part(source: &str, width: f32, links: Option<&Base>, theme: &Theme) -> El {
    let mut fonts = Fonts::new(theme);
    let [.., head, title] = fonts.heads;
    fonts.heads = [head, title, title, title];
    fonts.table = fonts.text;
    let mut blocks = read_message(source);
    let looks = code::colour(&mut blocks, theme);
    for block in &mut blocks {
        match block {
            Block::Text(says) => says.quiet.append(&mut says.files),
            Block::Table(rows) => rows
                .iter_mut()
                .flatten()
                .for_each(|cell| cell.quiet.append(&mut cell.files)),
            Block::Code { .. } | Block::Picture(_) | Block::Line(_) => {}
        }
    }
    let laid = blocks.iter().enumerate().map(|(nth, block)| {
        let before = nth.checked_sub(1).map(|before| &blocks[before]);
        let above = before.map_or(0.0, |before| gap(Some(before), block) * 0.7);
        Laid::new(block, above.round(), (width, width), &looks, &fonts).view(
            &[],
            None,
            links,
            theme,
        )
    });
    rune::col().w(width).children(laid)
}

/// One text of a block: all of it, or a cell of a table.
struct Cell {
    at: (f32, f32),
    width: f32,
    text: String,
    spans: Vec<Span>,
    links: Vec<(Range<usize>, String)>,
    files: Vec<(Range<usize>, String)>,
    quiet: Vec<(Range<usize>, String)>,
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
    /// The comments on it: how far down each one is.
    comments: Vec<(f32, Commented)>,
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
            quiet: says.quiet.clone(),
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
        let from = self.lines.get(line).map_or(0, |line| line.range.start);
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
            Mark::Code => Some(span.mono().size(font.size * CODE)),
            Mark::Ground => Some(code::ground(at, theme)),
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
    /// A block of one text, with so much free around that.
    fn one(cell: Cell, above: f32, pad: f32, width: f32, around: Around) -> Laid {
        Laid {
            height: above + cell.height() + 2.0 * pad,
            above,
            width,
            cells: vec![cell],
            around,
            comments: Vec::new(),
        }
    }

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
            comments: Vec::new(),
        }
    }

    /// `above`: what is free there. `wide`: code and tables go on to the right until there, before their lines break.
    fn new(
        block: &Block,
        above: f32,
        (width, wide): (f32, f32),
        looks: &[Look],
        fonts: &Fonts,
    ) -> Laid {
        let theme = &fonts.theme;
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
                let around = sign.map_or(Around::Nothing, |sign| Around::Sign(sign, left));
                Laid::one(cell, above, 0.0, width, around)
            }
            Block::Code {
                text,
                marks,
                depth,
                from,
                ..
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
                let width = left + room + 2.0 * PAD.0;
                Laid::one(cell, above, PAD.1, width, Around::Code(left))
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
                Laid::one(cell, above, PAD.1, width, Around::Picture)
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
                    comments: Vec::new(),
                }
            }
        }
    }

    /// `cursor`: its byte, and how it looks.
    pub fn view(
        &self,
        lit: &[Lit],
        cursor: Option<(usize, bool)>,
        links: Option<&Base>,
        theme: &Theme,
    ) -> El {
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
                all.child(back.radius(round::CARD).fill(ground::card(theme)))
            }
            Around::Sign(sign, left) => {
                let width = 2.0 * INDENT;
                let sign = item(sign, self.cells[0].font, width, theme);
                all.child(sign.absolute(left - width - 2.0, above))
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
            // Rune keeps the click on these for itself. One on a link to a file goes to `Reading::press`.
            for (at, url) in &cell.links {
                says = says.link(Link::new(at.clone(), url.clone()).help(url.clone()));
            }
            let mut says = says.on_link(|s: &mut Window, url, tx: &mut Tx| s.open_link(url, tx));
            if let Some(base) = links {
                let named = cell.files.iter().chain(&cell.quiet);
                says = links::mark(says, &cell.text, &cell.links, named, base, theme);
            }
            el().absolute(cell.at.0, cell.at.1).child(says)
        });
        let comments = self.comments.iter().map(|(y, one)| {
            let text = &one.text;
            let (card, _) = comment::band(text, one.is_gone, width, theme);
            card.absolute(0.0, *y)
        });
        all.children(cells).children(comments)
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
    fonts: Fonts,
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
    comments: Vec<Commented>,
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
    /// The cursor is so far down, in a text that is new.
    Cursor(f32),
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
        let mut own = before.unwrap_or_else(|| Reading::new(window, page, theme));
        own.fonts = Fonts::new(theme);
        let is_new = own.tick != page.tick || own.starts.is_empty();
        if is_new {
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
        if own.cursor != cursor && !is_new {
            own.was = Some(own.cursor);
        }
        own.cursor = cursor;
        own.at = at;
        let found = page.found().into_iter();
        let comments = page.comments();
        if own.comments != comments {
            own.comments = comments;
            own.laid.clear();
            own.ahead = None;
        }
        own.found = found
            .map(|[line, byte, len]| own.byte(line, byte)..own.byte(line, byte + len))
            .collect();
        own
    }

    fn new(window: u64, page: &Page, theme: &Theme) -> Reading {
        Reading {
            window,
            began: page.began(),
            tick: 0,
            fonts: Fonts::new(theme),
            source: String::new(),
            starts: Vec::new(),
            blocks: Vec::new(),
            begins: Vec::new(),
            looks: Vec::new(),
            coloured: (0, 0),
            at: At::default(),
            cursor: 0,
            was: Some(0),
            found: Vec::new(),
            comments: Vec::new(),
            laid: BTreeMap::new(),
            size: (0.0, 0.0),
            column: (0.0, 0.0),
            top: Top::Cursor(page.from() as f32 * theme.text.line_height),
            free: (0.0, 0.0),
            goal: 0.0,
            ahead: None,
            glide: Glide::default(),
            is_wheeled: false,
            button: Button::Up,
            bar: ScrollBar::default(),
        }
    }

    /// Another text. The cursor stays where one sees it, so nothing jumps when an agent writes.
    fn reads(&mut self, page: &Page) {
        if let Top::Block(..) = self.top {
            let far = 2.0 * self.size.1;
            let y = match self.blocks.is_empty() {
                true => ENDS,
                false => self.line_at(self.cursor).0,
            };
            self.top = Top::Cursor(y.clamp(-far, far));
            self.was = None;
        }
        self.source = page.lines.join("\n") + "\n";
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

    fn laid(&mut self, nth: usize) -> &Laid {
        let block = &self.blocks[nth];
        let above = gap(nth.checked_sub(1).map(|before| &self.blocks[before]), block);
        let width = (self.column.1, self.size.0 - self.column.0 - SIDE);
        if !self.laid.contains_key(&nth) {
            let mut laid = Laid::new(block, above, width, &self.looks, &self.fonts);
            for one in &self.comments {
                let (line, byte) = one.end;
                if self.block(self.byte(line, byte.saturating_sub(1))) == nth {
                    let (_, height) =
                        comment::band(&one.text, one.is_gone, width.0, &self.fonts.theme);
                    laid.comments.push((laid.height + BESIDE, one.clone()));
                    laid.height += BESIDE + height;
                }
            }
            self.laid.insert(nth, laid);
        }
        &self.laid[&nth]
    }

    /// How far below the top of the view a block begins. Without end: too far to look.
    fn distance(&mut self, to: usize) -> f32 {
        let Top::Block(top, y) = self.top else {
            return f32::INFINITY;
        };
        let mut far = 0.0;
        for nth in to.min(top)..to.max(top) {
            far += self.laid(nth).height;
            if far > 2.0 * self.size.1 {
                far = f32::INFINITY;
                break;
            }
        }
        if to < top { -far - y } else { far - y }
    }

    /// Where the line with this byte begins and ends in the view.
    fn line_at(&mut self, source: usize) -> (f32, f32) {
        let nth = self.block(source);
        let from = self.distance(nth);
        let laid = self.laid(nth);
        let (cell, byte) = laid.find(source);
        let cell = &laid.cells[cell];
        let y = from + cell.y(cell.line(byte));
        (y, y + cell.font.line_height)
    }

    /// Where the paragraphs, items, or code are that are selected, or have the cursor. Whoever writes about a sentence
    /// sees all of its paragraph.
    pub fn target(&mut self) -> Rect {
        let other = match self.at.selects {
            Selects::Nothing => self.cursor,
            Selects::Letters | Selects::Lines => self.byte(self.at.other.0, self.at.other.1),
        };
        let (first, last) = (self.cursor.min(other), self.cursor.max(other));
        let top = self.line_at(first).0.max(0.0);
        let last = self.block(last);
        let bottom = self.distance(last) + self.laid(last).height;
        Rect {
            x: self.column.0,
            y: top,
            w: self.column.1,
            h: bottom.min(self.size.1) - top,
        }
    }

    /// The line of the file with the cursor, from 1.
    pub fn line(&self) -> u64 {
        self.at.line as u64 + 1
    }

    /// The text of that line.
    pub fn under(&self) -> &str {
        self.source.lines().nth(self.at.line).unwrap_or_default()
    }

    /// Moves the view, and not over the ends of the page.
    fn shift(&mut self, by: f32) {
        let Top::Block(mut nth, y) = self.top else {
            return;
        };
        let mut y = y + by;
        while y < 0.0 && nth > 0 {
            nth -= 1;
            y += self.laid(nth).height;
        }
        while nth + 1 < self.blocks.len() && y >= self.laid(nth).height {
            y -= self.laid(nth).height;
            nth += 1;
        }
        self.top = Top::Block(nth, y.max(0.0));
        self.free = (0.0, 0.0);
        let height = self.size.1;
        let mut below = ENDS - y.max(0.0);
        for next in nth..self.blocks.len() {
            below += self.laid(next).height;
            if below > 2.0 * height {
                break;
            }
        }
        let mut above = y.max(0.0);
        for before in (0..nth).rev() {
            above += self.laid(before).height;
            if above > height {
                break;
            }
        }
        self.free = (above, (below - height).max(0.0));
        let over = height - below;
        if over > 0.5 && above > 0.0 {
            self.shift(-over.min(above));
        }
    }

    /// The page goes with the cursor.
    fn follow(&mut self) {
        let height = self.size.1;
        let margin = MARGIN.min(height / 4.0);
        if let Top::Cursor(to) = self.top {
            self.top = Top::Block(self.block(self.cursor), 0.0);
            let (y, _) = self.line_at(self.cursor);
            self.shift(y - to);
        }
        let Some(was) = self.was.take() else { return };
        let (mut top, mut end) = self.line_at(self.cursor);
        if self.at.jumps {
            let by = top - self.line_at(was).0;
            if by.is_finite() {
                self.shift(by);
                (top, end) = self.line_at(self.cursor);
            }
        }
        let by = (top - margin).min(0.0) + (end + margin - height).max(0.0);
        if by.abs() > height {
            // So far away, one looks for it in the middle.
            self.top = Top::Cursor(height / 2.0);
            self.follow();
        } else if by != 0.0 {
            self.shift(by);
        }
    }

    /// The next lines of the page above and below the cursor, and what shows there.
    fn look_ahead(&mut self) -> Ahead {
        let (own, goal) = (self.block(self.cursor), self.goal);
        let (mut first, mut last) = (own, own);
        let mut y = self.distance(own);
        let mut count = 0;
        while first > 0 && count < MOST {
            first -= 1;
            let laid = self.laid(first);
            y -= laid.height;
            count += laid.rows(goal).len();
        }
        count = self.laid(own).rows(goal).len();
        while last + 1 < self.blocks.len() && count < 2 * MOST {
            last += 1;
            count += self.laid(last).rows(goal).len();
        }
        let (mut lines, mut shown) = (Vec::new(), Vec::new());
        for nth in first..=last {
            let laid = &self.laid[&nth];
            for (cell, line) in laid.rows(goal) {
                let cell = &laid.cells[cell];
                let (start, to) = match cell.lines.get(line) {
                    Some(own) => (own.range.start, cell.byte(line, goal - cell.at.0)),
                    None => (0, 0),
                };
                let [starts, to] = [start, to].map(|at| self.place(cell.source(at)));
                let y = y + cell.y(line);
                lines.push(PageLine { starts, to, y });
            }
            for cell in &laid.cells {
                for (from, _) in &cell.from {
                    let (line, byte) = self.place(from.start);
                    shown.push((line, byte..byte + from.len()));
                }
            }
            y += laid.height;
        }
        shown.sort_by_key(|(line, at)| (*line, at.start));
        // One block can be a whole file, so only what is near goes out.
        let at = self.place(self.cursor);
        let here = lines.partition_point(|line| line.starts <= at);
        let near = here.saturating_sub(MOST)..lines.len().min(here + MOST);
        let has_start = first == 0 && near.start == 0;
        let has_end = last + 1 == self.blocks.len() && near.end == lines.len();
        let lines = lines[near].to_vec();
        let row = |line: Option<&PageLine>| line.map_or(0, |line| line.starts.0);
        let first = if has_start { 0 } else { row(lines.first()) };
        let last = if has_end {
            self.starts.len()
        } else {
            row(lines.last())
        };
        shown.retain(|(line, _)| (first..=last).contains(line));
        Ahead {
            tick: self.tick,
            half: self.size.1 / 2.0,
            has_start,
            has_end,
            first,
            last,
            lines,
            shown,
        }
    }

    /// What Neovim must hear before the next key, if anything.
    fn tells(&mut self) -> Option<Vec<Value>> {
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
                let laid = self.laid(nth);
                let (cell, byte) = laid.find(cursor);
                let cell = &laid.cells[cell];
                self.goal = cell.at.0 + cell.x(cell.line(byte), byte);
            }
        }
        let ahead = self.look_ahead();
        let args = ahead.args(self.window);
        self.ahead = Some(ahead);
        Some(args)
    }

    /// The page in a pane of this size, and what Neovim must hear: what is ahead, and where the cursor goes.
    pub fn view(
        &mut self,
        size: (f32, f32),
        links: Option<&Base>,
        shows: &Shows,
    ) -> (El, Vec<Input>) {
        let theme = shows.theme;
        let all = el().w_full().h_full().clip_corners([0.0; 4]);
        if self.blocks.is_empty() {
            let says = text("There is nothing to read in this file yet.")
                .font(theme.font)
                .color(rgb(theme.quiet));
            return (all.center().child(says), Vec::new());
        }
        if self.size != size {
            self.size = size;
            let width = (size.0 - 2.0 * SIDE)
                .min(letters(self.fonts.text) * WIDER)
                .max(1.0)
                .floor();
            self.column = (((size.0 - width) / 2.0).floor(), width);
            self.laid.clear();
            self.ahead = None;
        }
        let before = self.top;
        self.follow();
        self.shift(0.0);
        let Top::Block(top, y) = self.top else {
            return (all, Vec::new());
        };
        let mut goes = None;
        if self.is_wheeled && self.glide.rests() {
            self.is_wheeled = false;
            goes = self.goes_along();
        }
        let mut follows = None;
        if let Button::Down(at) | Button::Selects(Some(at)) | Button::Clicked(at) = self.button {
            let (to, file) = self.point(at.0 - self.column.0, at.1);
            let selects = matches!(self.button, Button::Selects(_));
            goes = Some(self.goes_to(to, Some(selects)));
            self.button = match self.button {
                Button::Selects(_) => Button::Selects(None),
                Button::Clicked(_) => {
                    follows = file.map(|path| vec![self.window.into(), path.into()]);
                    Button::Up
                }
                _ => Button::Held(at),
            };
        }
        let ahead = self.tells();
        if self.top != before || !self.glide.rests() {
            let (last, _) = self.point(0.0, size.1);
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
            at -= self.laid(nth).height;
        }
        let from = self.glide.around().0 as f32 * ROW;
        let mut blocks = Vec::new();
        while nth < self.blocks.len() && at < size.1 + spare {
            let laid = self.laid(nth);
            let block = laid.view(&lit, cursor.filter(|_| nth == own), links, theme);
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
        // The cursor is at the link before that is followed, so Ctrl+O leads back there.
        let tells = [
            goes.map(|args| Input::Page(OfPage::Place, args)),
            ahead.map(|args| Input::Page(OfPage::Ahead, args)),
            follows.map(|args| Input::Page(OfPage::Follow, args)),
        ];
        (all, tells.into_iter().flatten().collect())
    }

    /// The selection and the matches of the search, by the bytes of the source.
    fn lit(&self, theme: &Theme) -> Vec<Lit> {
        let found = self.found.iter().filter_map(|at| {
            let is_this = at.contains(&self.cursor);
            let look = Look::of_group(if is_this { "CurSearch" } else { "Search" }, theme);
            Some((at.clone(), rgb(look.background?), look.color.map(rgb)))
        });
        let commented = self.comments.iter().filter_map(|one| {
            let from = one.words.filter(|_| !one.is_gone)?;
            let words = self.byte(from.0, from.1)..self.byte(one.end.0, one.end.1);
            Some((words, rgb(theme.behind(Behind::Same)), None))
        });
        let mut lit: Vec<_> = commented.chain(found).collect();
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
        lit.extend(selected.map(|at| (at, rgb(theme.selection), None)));
        lit
    }

    /// The byte of the source at a place of the column, and the path of the link to a file that is there.
    fn point(&mut self, x: f32, y: f32) -> (usize, Option<String>) {
        let Top::Block(mut nth, from) = self.top else {
            return (self.cursor, None);
        };
        let mut at = -from;
        while nth + 1 < self.blocks.len() && at + self.laid(nth).height <= y {
            at += self.laid(nth).height;
            nth += 1;
        }
        let laid = self.laid(nth);
        let rows = laid.rows(x);
        let line = |(cell, line): &Row| at + laid.cells[*cell].y(*line);
        let row = rows[rows.partition_point(|row| line(row) <= y).max(1) - 1];
        let (y, cell, line) = (y - line(&row), &laid.cells[row.0], row.1);
        if cell.lines.is_empty() {
            return (cell.source(0), None);
        }
        let (x, size) = (x - cell.at.0, cell.font.size);
        let byte = cell.byte(line, x);
        let is_on = (x - cell.x(line, byte)).abs() < size && (0.0..=1.5 * size).contains(&y);
        let mut files = cell
            .files
            .iter()
            .filter(|(at, _)| is_on && at.contains(&byte));
        (
            cell.source(byte),
            files.next().map(|(_, path)| path.clone()),
        )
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
    fn goes_along(&mut self) -> Option<Vec<Value>> {
        let height = self.size.1;
        let margin = MARGIN.min(height / 4.0);
        let (top, end) = self.line_at(self.cursor);
        if top >= 0.0 && end <= height {
            return None;
        }
        let y = if top < 0.0 { margin } else { height - margin };
        let (to, _) = self.point(self.goal, y);
        Some(self.goes_to(to, None))
    }

    /// The look is another one. The page stays where it is.
    pub fn renew(&mut self) {
        (self.size, self.coloured) = ((0.0, 0.0), (0, 0));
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
            .map(|block| Laid::new(block, 0.0, (width, width), &[], &fonts));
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
                Laid::new(&block, 0.0, (500.0, 800.0), &[], &fonts);
            }
        }
        assert!(began.elapsed().as_secs() < 10, "{:?}", began.elapsed());
    }
}
