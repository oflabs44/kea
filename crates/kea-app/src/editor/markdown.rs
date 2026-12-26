//! The Markdown of a language server, as the blocks that a card draws. Rune's parser reads it. That one is safe against
//! what nobody wrote by hand, such as a thousand lists inside of each other.

use std::ops::Range;

use rune_markdown::{Event, Options, Parser, Tag, TagEnd};

/// Deeper lists are text.
const DEPTH: usize = 12;

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(Text),
    /// `marks`: the bytes that have a highlight, by its number.
    Code {
        text: String,
        marks: Vec<(Range<usize>, usize)>,
        depth: usize,
    },
    Line,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Text {
    pub text: String,
    pub marks: Vec<(Range<usize>, Mark)>,
    /// Where they lead to.
    pub links: Vec<(Range<usize>, String)>,
    /// In so many lists and quotes.
    pub depth: usize,
    /// What stands before it in a list.
    pub sign: Option<String>,
    pub is_heading: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Strong,
    Slanted,
    Code,
}

/// Whether a card opens it: only a page. Nothing else starts because somebody clicked in a text.
pub fn is_link(url: &str) -> bool {
    let url = url.trim_start().to_ascii_lowercase();
    ["http://", "https://"]
        .iter()
        .any(|start| url.starts_with(start))
}

#[derive(Default)]
struct Reader {
    blocks: Vec<Block>,
    text: Text,
    /// Each open list, with its next number.
    lists: Vec<Option<u64>>,
    quotes: usize,
    sign: Option<String>,
    /// Where bold and slanted text and links began that are not over.
    open: Vec<usize>,
    links: Vec<(usize, String)>,
    /// Which bytes of the source are in which block of code, and where there.
    pieces: Vec<(Range<usize>, usize, usize)>,
}

/// `marks`: the highlights of the code in it, by the bytes of the source.
pub fn read(source: &str, marks: &[(Range<usize>, usize)]) -> Vec<Block> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_AUTOLINKS;
    let mut reader = Reader::default();
    let mut is_code = false;
    for (event, from) in
        Parser::new_ext_with_max_block_depth(source, options, DEPTH).into_offset_iter()
    {
        match event {
            Event::Start(Tag::CodeBlock(_)) => {
                reader.end();
                is_code = true;
                let depth = reader.depth();
                let (text, marks) = Default::default();
                reader.blocks.push(Block::Code { text, marks, depth });
            }
            Event::End(TagEnd::CodeBlock) => is_code = false,
            Event::Text(text) if is_code => reader.code(&text, from),
            event => reader.takes(event),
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
        if let Block::Code { text, marks, .. } = block {
            text.truncate(text.trim_end().len());
            cut(marks, text.len());
        }
    }
    (reader.blocks).retain(|block| !matches!(block, Block::Code { text, .. } if text.is_empty()));
    reader.blocks
}

impl Reader {
    fn depth(&self) -> usize {
        self.lists.len().saturating_sub(1) + self.quotes
    }

    /// The text until here is a block.
    fn end(&mut self) {
        let mut text = std::mem::take(&mut self.text);
        text.text.truncate(text.text.trim_end().len());
        if text.text.is_empty() {
            return;
        }
        cut(&mut text.marks, text.text.len());
        cut(&mut text.links, text.text.len());
        text.sign = self.sign.take();
        // What follows in an item stands below its words.
        text.depth = self.depth() + usize::from(text.sign.is_none() && !self.lists.is_empty());
        self.blocks.push(Block::Text(text));
    }

    fn code(&mut self, piece: &str, from: Range<usize>) {
        let block = self.blocks.len() - 1;
        if let Some(Block::Code { text, .. }) = self.blocks.last_mut() {
            // Else some letters are other ones than in the source.
            if from.len() == piece.len() {
                self.pieces.push((from, block, text.len()));
            }
            text.push_str(piece);
        }
    }

    fn mark(&mut self, from: usize, mark: Mark) {
        self.text.marks.push((from..self.text.text.len(), mark));
    }

    fn takes(&mut self, event: Event) {
        let at = self.text.text.len();
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { .. } => self.text.is_heading = true,
                Tag::BlockQuote(_) => self.quotes += 1,
                Tag::List(first) => {
                    self.end();
                    self.lists.push(first);
                }
                Tag::Item => {
                    self.sign = Some(match self.lists.last_mut() {
                        Some(Some(number)) => {
                            *number += 1;
                            format!("{}.", *number - 1)
                        }
                        _ => "\u{2022}".to_owned(),
                    });
                }
                Tag::Emphasis | Tag::Strong => self.open.push(at),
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
                // A row of a table is a line.
                TagEnd::TableCell => self.text.text.push_str("   "),
                TagEnd::TableHead | TagEnd::TableRow => self.text.text.push('\n'),
                TagEnd::Table => self.end(),
                TagEnd::Emphasis | TagEnd::Strong => {
                    let mark = match tag {
                        TagEnd::Strong => Mark::Strong,
                        _ => Mark::Slanted,
                    };
                    if let Some(from) = self.open.pop() {
                        self.mark(from, mark);
                    }
                }
                TagEnd::Link => {
                    if let Some((from, url)) = self.links.pop()
                        && is_link(&url)
                    {
                        self.text.links.push((from..at, url));
                    }
                }
                _ => {}
            },
            Event::Code(code) => {
                self.text.text.push_str(&code);
                self.mark(at, Mark::Code);
            }
            Event::InlineHtml(tag) if tag.starts_with("<br") => self.text.text.push('\n'),
            // It can also be a type, such as `Vec<T>` without its marks.
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.text.text.push_str(&text);
            }
            Event::SoftBreak => self.text.text.push(' '),
            Event::HardBreak => self.text.text.push('\n'),
            Event::Rule => {
                self.end();
                self.blocks.push(Block::Line);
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

    fn texts(source: &str) -> Vec<(usize, Option<String>, String)> {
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
        let sign = |sign: &str| Some(sign.to_owned());
        assert_eq!(
            texts(source),
            [
                (0, None, "Price".to_owned()),
                (0, None, "What one line costs.".to_owned()),
                (0, sign("\u{2022}"), "a".to_owned()),
                (1, sign("1."), "b".to_owned()),
                (1, None, "more".to_owned()),
                (0, sign("\u{2022}"), "c".to_owned()),
                (0, None, "a   b   \nlong   d".to_owned()),
            ]
        );
        assert!(read(source, &[]).contains(&Block::Line));
    }

    #[test]
    fn the_colours_of_code_are_at_its_letters_also_in_a_list() {
        let source = "x\n- y\n  ```rust\n  let a;\n  let b;\n  ```\n";
        let lets = source.match_indices("let").map(|(at, _)| (at..at + 3, 7));
        let blocks = read(source, &lets.collect::<Vec<_>>());
        let code = blocks.iter().find_map(|block| match block {
            Block::Code { text, marks, .. } => Some((&text[..], marks.clone())),
            _ => None,
        });
        assert_eq!(code, Some(("let a;\nlet b;", vec![(0..3, 7), (7..10, 7)])));
    }

    #[test]
    fn a_link_never_starts_a_program_and_a_picture_is_only_its_words() {
        let source =
            "[a](javascript:x) [b](file:///s/x) [c](https://a.test/x) ![d](https://a.test/d.png)";
        let blocks = read(source, &[]);
        let Some(Block::Text(text)) = blocks.first() else {
            panic!("{blocks:?}");
        };
        assert_eq!(text.text, "a b c d");
        assert_eq!(text.links, [(4..5, "https://a.test/x".to_owned())]);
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
