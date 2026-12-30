//! Markdown as the blocks that a card and a page draw. Rune's parser reads it. That one is safe against
//! what nobody wrote by hand, such as a thousand lists inside of each other.

use std::ops::Range;

use rune_markdown::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::links;

/// Deeper lists are text.
const DEPTH: usize = 12;
/// A narrow space at which no line breaks.
const ROOM: char = '\u{202f}';

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(Text),
    /// `marks`: the bytes that have a highlight, by its number. `language`: as it was written, and often nothing.
    Code {
        language: String,
        text: String,
        marks: Vec<(Range<usize>, usize)>,
        depth: usize,
        from: From,
    },
    /// The rows, each with its cells. The first one is the head.
    Table(Vec<Vec<Text>>),
    /// What it shows, in words. Nothing loads it.
    Picture(Text),
    /// The byte of the source where it begins.
    Line(usize),
}

/// The pieces of the source that show, in order, and where each begins in the text. One with another length than its text
/// has other letters there, such as `&amp;`.
pub type From = Vec<(Range<usize>, usize)>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Text {
    pub text: String,
    pub marks: Vec<(Range<usize>, Mark)>,
    /// Where they lead to.
    pub links: Vec<(Range<usize>, String)>,
    /// Links to files: only a page has a folder that they are in.
    pub files: Vec<(Range<usize>, String)>,
    /// Those that look like text, and open only with the key of a link held: to mail, and to files in a message.
    pub quiet: Vec<(Range<usize>, String)>,
    /// In so many lists and quotes.
    pub depth: usize,
    /// What stands before it in a list.
    pub sign: Option<Sign>,
    pub is_quote: bool,
    /// 1 for the largest heading. 0: it is none.
    pub level: usize,
    pub from: From,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Sign {
    Dot,
    Number(u64),
    /// A task, and whether it is done.
    Task(bool),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Strong,
    Slanted,
    Code,
    /// The ground behind code, in a message: the code with a little room at both ends.
    Ground,
    Struck,
}

/// Whether a card opens it: only a page. Nothing else starts because somebody clicked in a text.
pub fn is_link(url: &str) -> bool {
    let url = url.trim_start().to_ascii_lowercase();
    ["http://", "https://"]
        .iter()
        .any(|start| url.starts_with(start))
}

/// A path, or a part of this page. The server decides whether it opens.
fn is_file(url: &str) -> bool {
    let start = url.split(['/', '?', '#']).next().unwrap_or_default();
    !start.contains(':')
        && !url.starts_with('?')
        && url != "#"
        && !url.starts_with("//")
        && !url.is_empty()
}

#[derive(Default)]
struct Reader {
    breaks: Breaks,
    blocks: Vec<Block>,
    text: Text,
    /// Each open list, with its next number.
    lists: Vec<Option<u64>>,
    quotes: usize,
    sign: Option<Sign>,
    /// The table that is open, and its last row.
    rows: Vec<Vec<Text>>,
    row: Vec<Text>,
    /// Where the words of the picture that is open begin.
    picture: Option<usize>,
    /// Where bold and slanted text and links began that are not over.
    open: Vec<usize>,
    links: Vec<(usize, String)>,
    /// Which bytes of the source are in which block of code, and where there.
    pieces: Vec<(Range<usize>, usize, usize)>,
}

/// How a single line break in a paragraph shows.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Breaks {
    /// As Markdown has it: the lines of a paragraph are one.
    #[default]
    Joined,
    /// As an agent or a person writes in a chat: each line stays a line.
    Kept,
}

/// `marks`: the highlights of the code in it, by the bytes of the source.
pub fn read(source: &str, marks: &[(Range<usize>, usize)]) -> Vec<Block> {
    read_with(source, marks, Breaks::Joined)
}

/// What somebody wrote as a message: each line stays a line, and a line at the start after a list is no more a part of
/// it. Agents write so, and Markdown would join both into the last item.
pub fn read_message(source: &str) -> Vec<Block> {
    read_with(&apart(source), &[], Breaks::Kept)
}

/// An empty line between a list and a line at the start that follows it, outside of code.
fn apart(source: &str) -> String {
    let mut all = String::with_capacity(source.len() + 16);
    let mut is_list = false;
    // What opened the code that one is in.
    let mut fence: Option<(char, usize)> = None;
    for line in source.split_inclusive('\n') {
        let words = line.trim_start_matches([' ', '\t']);
        let marks = |mark: char| words.chars().take_while(|c| *c == mark).count();
        let opens = ['`', '~'].into_iter().find(|mark| marks(*mark) >= 3);
        match (fence, opens) {
            (Some((mark, count)), _) => {
                if marks(mark) >= count && words[marks(mark)..].trim().is_empty() {
                    fence = None;
                }
            }
            (None, Some(mark)) => fence = Some((mark, marks(mark))),
            (None, None) if words.trim().is_empty() => is_list = false,
            (None, None) if is_item(words) => is_list = true,
            (None, None) if is_list && words.len() == line.len() => {
                all.push('\n');
                is_list = false;
            }
            (None, None) => {}
        }
        all.push_str(line);
    }
    all
}

/// Whether a line, without its indent, begins an item of a list.
fn is_item(words: &str) -> bool {
    let digits = words.bytes().take_while(u8::is_ascii_digit).count();
    let rest = match digits {
        0 => words.strip_prefix(['-', '*', '+']),
        1..=9 => words[digits..].strip_prefix(['.', ')']),
        _ => None,
    };
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t', '\n', '\r']))
}

fn read_with(source: &str, marks: &[(Range<usize>, usize)], breaks: Breaks) -> Vec<Block> {
    let options = Options::ENABLE_TABLES
        | Options::TABLES_INTERRUPT_PARAGRAPH
        | Options::ENABLE_AUTOLINKS
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH;
    // What some tools keep before the text is no heading. It has as many bytes as code.
    let front = source
        .strip_prefix("---\n")
        .and_then(|rest| rest.find("\n---\n"));
    let front = front.map(|end| format!("```{}```{}", &source[3..end + 5], &source[end + 8..]));
    let source = front.as_deref().unwrap_or(source);
    let mut reader = Reader {
        breaks,
        ..Reader::default()
    };
    let mut is_code = false;
    for (event, from) in
        Parser::new_ext_with_max_block_depth(source, options, DEPTH).into_offset_iter()
    {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                reader.end();
                let language = match kind {
                    CodeBlockKind::Fenced(says) => {
                        let mut words = says.split([' ', ',', '{']);
                        words.next().unwrap_or_default().to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                is_code = true;
                let depth = reader.depth();
                let (text, marks, from) = Default::default();
                (reader.blocks).push(Block::Code {
                    language,
                    text,
                    marks,
                    depth,
                    from,
                });
            }
            Event::End(TagEnd::CodeBlock) => is_code = false,
            Event::Text(text) if is_code => reader.code(&text, from),
            event => reader.takes(event, from),
        }
    }
    reader.end();
    for (mark, highlight) in marks {
        let at = (reader.pieces).partition_point(|(from, ..)| from.end <= mark.start);
        if let Some((from, block, start)) = reader.pieces.get(at)
            && from.start <= mark.start
            && mark.end <= from.end
            && let Block::Code { marks, .. } = &mut reader.blocks[*block]
        {
            let start = start + mark.start - from.start;
            marks.push((start..start + mark.len(), *highlight));
        }
    }
    for block in &mut reader.blocks {
        if let Block::Code {
            text, marks, from, ..
        } = block
        {
            text.truncate(text.trim_end().len());
            cut(marks, text.len());
            from.retain(|(_, at)| *at < text.len());
        }
    }
    (reader.blocks).retain(|block| !matches!(block, Block::Code { text, .. } if text.is_empty()));
    reader.blocks
}

impl Reader {
    fn depth(&self) -> usize {
        self.lists.len().saturating_sub(1) + self.quotes
    }

    fn takes_text(&mut self) -> Text {
        let mut text = std::mem::take(&mut self.text);
        text.text.truncate(text.text.trim_end().len());
        cut(&mut text.marks, text.text.len());
        cut(&mut text.links, text.text.len());
        cut(&mut text.files, text.text.len());
        cut(&mut text.quiet, text.text.len());
        text.from.retain(|(_, at)| *at < text.text.len());
        text
    }

    /// Text that shows, and where it is in the source.
    fn push(&mut self, text: &str, from: Range<usize>) {
        self.text.from.push((from, self.text.text.len()));
        self.text.text.push_str(text);
    }

    /// The text until here is a block.
    fn end(&mut self) {
        let mut text = self.takes_text();
        if text.text.is_empty() {
            return;
        }
        text.sign = self.sign.take();
        text.is_quote = self.quotes > 0;
        // What follows in an item stands below its words.
        text.depth = self.depth() + usize::from(text.sign.is_none() && !self.lists.is_empty());
        self.blocks.push(Block::Text(text));
    }

    fn code(&mut self, piece: &str, from: Range<usize>) {
        let block = self.blocks.len() - 1;
        if let Some(Block::Code {
            text, from: all, ..
        }) = self.blocks.last_mut()
        {
            if from.len() != piece.len() {
                // Some letters are other ones than in the source.
                all.push((from, text.len()));
                text.push_str(piece);
                return;
            }
            // Only the font of the system has room for a tab.
            let mut start = from.start;
            for part in piece.split_inclusive('\t') {
                let words = part.trim_end_matches('\t');
                let end = start + words.len();
                if !words.is_empty() {
                    all.push((start..end, text.len()));
                    self.pieces.push((start..end, block, text.len()));
                    text.push_str(words);
                }
                if words.len() < part.len() {
                    all.push((end..end + 1, text.len()));
                    text.push_str("    ");
                }
                start += part.len();
            }
        }
    }

    fn mark(&mut self, from: usize, mark: Mark) {
        self.text.marks.push((from..self.text.text.len(), mark));
    }

    fn takes(&mut self, event: Event, from: Range<usize>) {
        let at = self.text.text.len();
        match event {
            // A block can follow the words of an item without an end between them.
            Event::Start(Tag::HtmlBlock | Tag::Table(_)) => self.end(),
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    self.end();
                    self.text.level = level as usize;
                }
                Tag::BlockQuote(_) => {
                    self.end();
                    self.quotes += 1;
                }
                Tag::List(first) => {
                    self.end();
                    self.lists.push(first);
                }
                Tag::Item => {
                    self.sign = Some(match self.lists.last_mut() {
                        Some(Some(number)) => {
                            *number += 1;
                            Sign::Number(*number - 1)
                        }
                        _ => Sign::Dot,
                    });
                }
                Tag::Emphasis | Tag::Strong | Tag::Strikethrough => self.open.push(at),
                Tag::Image { .. } => self.picture = Some(at),
                Tag::Link { dest_url, .. } => self.links.push((at, dest_url.into_owned())),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::HtmlBlock => {
                    self.end();
                }
                TagEnd::BlockQuote(_) => {
                    self.end();
                    self.quotes -= 1;
                }
                TagEnd::List(_) => {
                    self.end();
                    self.lists.pop();
                }
                TagEnd::TableCell => {
                    let cell = self.takes_text();
                    self.row.push(cell);
                }
                TagEnd::TableHead | TagEnd::TableRow => {
                    self.rows.push(std::mem::take(&mut self.row));
                }
                TagEnd::Table => {
                    let rows = std::mem::take(&mut self.rows);
                    self.blocks.push(Block::Table(rows));
                }
                TagEnd::Image => {
                    // One between words is only its own words.
                    if self.picture.take() == Some(0) && self.rows.is_empty() {
                        self.text.from.insert(0, (from.start..from.start + 1, 0));
                        let mut says = self.takes_text();
                        says.from.truncate(1);
                        self.blocks.push(Block::Picture(says));
                    }
                }
                TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                    let mark = match tag {
                        TagEnd::Strong => Mark::Strong,
                        TagEnd::Strikethrough => Mark::Struck,
                        _ => Mark::Slanted,
                    };
                    if let Some(from) = self.open.pop() {
                        self.mark(from, mark);
                    }
                }
                TagEnd::Link => match self.links.pop() {
                    Some((from, url)) if is_link(&url) => {
                        self.text.links.push((from..at, url));
                    }
                    Some((from, url)) if is_file(&url) => {
                        self.text.files.push((from..at, url));
                    }
                    Some((from, url)) if links::is_address(&url) => {
                        self.text.quiet.push((from..at, url));
                    }
                    _ => {}
                },
                _ => {}
            },
            Event::Code(code) => {
                // Its marks and the spaces at its ends do not show.
                let hidden = (from.len() - code.len().min(from.len())) / 2;
                let has_ground = self.breaks == Breaks::Kept;
                if has_ground {
                    self.text.text.push(ROOM);
                }
                let begin = self.text.text.len();
                self.push(&code, from.start + hidden..from.end - hidden);
                self.mark(begin, Mark::Code);
                if has_ground {
                    self.text.text.push(ROOM);
                    self.mark(at, Mark::Ground);
                }
            }
            Event::InlineHtml(tag) if tag.starts_with("<br") => self.text.text.push('\n'),
            // It can also be a type, such as `Vec<T>` without its marks.
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.push(&text, from);
            }
            Event::TaskListMarker(is_done) => self.sign = Some(Sign::Task(is_done)),
            Event::SoftBreak => self.text.text.push(match self.breaks {
                Breaks::Joined => ' ',
                Breaks::Kept => '\n',
            }),
            Event::HardBreak => self.text.text.push('\n'),
            Event::Rule => {
                self.end();
                self.blocks.push(Block::Line(from.start));
            }
            _ => {}
        }
    }
}

/// Nothing of them is after the end of the text.
fn cut<T>(marks: &mut Vec<(Range<usize>, T)>, end: usize) {
    marks.retain(|(at, _)| at.start < end);
    for (at, _) in marks {
        at.end = at.end.min(end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str) -> Vec<(usize, Option<Sign>, String)> {
        let blocks = read(source, &[]).into_iter();
        let texts = blocks.filter_map(|block| match block {
            Block::Text(text) => Some((text.depth, text.sign, text.text)),
            _ => None,
        });
        texts.collect()
    }

    #[test]
    fn nothing_of_the_markdown_itself_is_in_the_text() {
        let source = "## Price\nWhat **one** `line` [costs](https://a.test/x).\n\n- a\n  1. b\n\n  more\n- c\n\n---\n| a | b |\n|---|---|\n| long | d |";
        assert_eq!(
            texts(source),
            [
                (0, None, "Price".to_owned()),
                (0, None, "What one line costs.".to_owned()),
                (0, Some(Sign::Dot), "a".to_owned()),
                (1, Some(Sign::Number(1)), "b".to_owned()),
                (1, None, "more".to_owned()),
                (0, Some(Sign::Dot), "c".to_owned()),
            ]
        );
        let blocks = read(source, &[]);
        assert!(matches!(blocks[6], Block::Line(_)));
        let Block::Table(rows) = &blocks[7] else {
            panic!("{blocks:?}");
        };
        let rows = rows.iter().map(|row| row.iter().map(|cell| &cell.text[..]));
        let rows: Vec<Vec<_>> = rows.map(Iterator::collect).collect();
        assert_eq!(rows, [["a", "b"], ["long", "d"]]);
    }

    #[test]
    fn a_message_keeps_its_lines_and_a_line_after_a_list_is_no_more_of_it() {
        let source = "Done.\nProof:\n1. PR 86\n2. Tests pass\n   in CI\nNot tried: Safari.\n- a\n  - b\nc\n```\n- d\ne\n```\n![f](https://a.test/f.png)";
        let blocks = read_message(source);
        let texts = blocks.iter().map(|block| match block {
            Block::Text(text) => (text.depth, text.sign.clone(), &text.text[..]),
            Block::Code { text, .. } => (0, None, &text[..]),
            Block::Picture(words) => (9, None, &words.text[..]),
            _ => panic!("{block:?}"),
        });
        assert_eq!(
            texts.collect::<Vec<_>>(),
            [
                (0, None, "Done.\nProof:"),
                (0, Some(Sign::Number(1)), "PR 86"),
                (0, Some(Sign::Number(2)), "Tests pass\nin CI"),
                (0, None, "Not tried: Safari."),
                (0, Some(Sign::Dot), "a"),
                (1, Some(Sign::Dot), "b"),
                (0, None, "c"),
                (0, None, "- d\ne"),
                (9, None, "f"),
            ]
        );
    }

    #[test]
    fn the_colours_of_code_are_at_its_letters_also_in_a_list() {
        let source = "x\n- y\n  ```rust\n  let a;\n  \tlet b;\n  ```\n";
        let lets = source.match_indices("let").map(|(at, _)| (at..at + 3, 7));
        let blocks = read(source, &lets.collect::<Vec<_>>());
        let code = blocks.iter().find_map(|block| match block {
            Block::Code { text, marks, .. } => Some((&text[..], marks.clone())),
            _ => None,
        });
        assert_eq!(
            code,
            Some(("let a;\n    let b;", vec![(0..3, 7), (11..14, 7)]))
        );
    }

    #[test]
    fn a_link_never_starts_a_program_and_a_picture_is_only_its_words() {
        let source = "[a](javascript:x) [b](file:///s/x) [c](https://a.test/x) [e](docs/a.md#b) [f](//a.test/x) [g](#b) ![d](https://a.test/d.png)";
        let blocks = read(source, &[]);
        let Some(Block::Text(text)) = blocks.first() else {
            panic!("{blocks:?}");
        };
        assert_eq!(text.text, "a b c e f g d");
        assert_eq!(text.links, [(4..5, "https://a.test/x".to_owned())]);
        assert_eq!(
            text.files,
            [(6..7, "docs/a.md#b".to_owned()), (10..11, "#b".to_owned())]
        );
    }

    #[test]
    fn a_block_right_below_the_words_of_an_item_is_a_block_of_its_own() {
        let source = "- a\n  > b\n- c\n  # d\n- e\n  | f |\n  |---|\n";
        let words = texts(source).into_iter().map(|(.., words)| words);
        assert_eq!(words.collect::<Vec<_>>(), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn what_stands_before_the_text_is_code_at_its_own_bytes() {
        let source = "---\ntitle: a\n---\n# B\n";
        let blocks = read(source, &[]);
        let [Block::Code { text, from, .. }, Block::Text(title)] = &blocks[..] else {
            panic!("{blocks:?}");
        };
        assert_eq!(
            (&text[..], &source[from[0].0.clone()]),
            ("title: a", "title: a\n")
        );
        assert_eq!((title.level, &source[title.from[0].0.clone()]), (1, "B"));
    }

    #[test]
    fn no_mark_reaches_past_the_end_of_its_text() {
        let blocks = read("`a  `\n\n```\nb\n\n```\n", &[(11..13, 7)]);
        let [Block::Text(text), Block::Code { marks, .. }] = &blocks[..] else {
            panic!("{blocks:?}");
        };
        assert_eq!(text.marks, [(0..1, Mark::Code)]);
        assert_eq!(*marks, [(0..1, 7)]);
    }

    #[test]
    fn a_text_that_nobody_wrote_by_hand_is_read_at_once() {
        let nested: String = (0..1000)
            .map(|n| format!("{}- x\n", " ".repeat(n * 2)))
            .collect();
        let began = std::time::Instant::now();
        for source in [
            "*".repeat(32768),
            "[".repeat(32768),
            "a".repeat(32768),
            nested,
        ] {
            for (depth, ..) in texts(&source) {
                assert!(depth <= DEPTH);
            }
        }
        assert!(began.elapsed().as_secs() < 5);
    }
}
