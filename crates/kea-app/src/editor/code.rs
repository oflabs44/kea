//! Code in a text: the ground of a word of it, and the colours of a block that no Neovim has, such as one in a task.
//! Rune's highlighter says what each word is, and the table of the editor (`look.rs`) gives the colour.

use std::ops::Range;

use rune::Span;
use rune_highlights::{Highlighter, Lang, Token};

use super::card::painted;
use super::look::Look;
use super::markdown::Block;
use crate::ground;
use crate::theme::Theme;

/// Longer code stays plain: nobody reads it in a text.
const LONG: usize = 32 << 10;

/// Marks the code whose language is named. Has the look of each mark.
pub fn colour(blocks: &mut [Block], theme: &Theme) -> Vec<Look> {
    let mut reader = Highlighter::new();
    for block in blocks {
        if let Block::Code {
            language,
            text,
            marks,
            ..
        } = block
            && text.len() <= LONG
        {
            let mut words = reader.highlight(Lang::from_name_or_auto(language), text);
            let mut after = Token::NONE;
            for (_, token) in words.iter_mut().rev() {
                // The sign of a line in a diff has the colour of its line.
                if token.name() == "punctuation.special" && after.name().starts_with("diff.") {
                    *token = after;
                }
                after = *token;
            }
            *marks = (words.into_iter())
                .map(|(at, token)| (at, token.index()))
                .collect();
        }
    }
    let look = |token: Token| Look::of_group(&group(token.name()), theme);
    Token::all().map(look).collect()
}

/// The name that Tree-sitter has for what the highlighter calls so.
fn group(token: &str) -> String {
    let same = match token {
        "title" => "markup.heading",
        "text.literal" => "markup.raw",
        "link_text" | "link_uri" => "markup.link",
        "preproc" => "keyword",
        "string.regex" => "string.regexp",
        "variable.special" => "variable.builtin",
        "variant" => "constant",
        selector if selector.starts_with("selector") => "tag",
        token => token,
    };
    format!("@{same}")
}

/// What lies behind code in a text, and the colour of its letters.
pub fn ground(at: &Range<usize>, theme: &Theme) -> Span {
    let look = Look::of_group("@markup.raw", theme);
    let span = painted(&look, at.start, at.end, theme);
    let span = span.unwrap_or_else(|| Span::new(at.start, at.end));
    span.bg(ground::control(theme), 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::markdown::read_message;

    /// The names are Rune's own, and can change with it.
    #[test]
    fn code_has_colours_in_each_language_that_agents_write() {
        let theme = Theme::default();
        let colours = |language: &str, code: &str| {
            let mut blocks = read_message(&format!("```{language}\n{code}\n```"));
            let looks = colour(&mut blocks, &theme);
            let Some(Block::Code { text, marks, .. }) = blocks.pop() else {
                unreachable!()
            };
            let marks = marks.into_iter();
            let marks =
                marks.filter_map(|(at, look)| Some((text[at].to_owned(), looks[look].color?)));
            marks.collect::<Vec<_>>()
        };
        let keyword = Look::of_group("@keyword", &theme).color.unwrap();
        for (language, code, word) in [
            ("rust,ignore", "let a = 1;", "let"),
            ("ts", "const a = 1;", "const"),
            ("js", "const a = 1;", "const"),
            ("svelte", "{#if a}b{/if}", "#if"),
            ("go", "func a() {}", "func"),
            ("php", "function a() {}", "function"),
            ("sh", "if a; then b; fi", "if"),
            ("sql", "select a from b", "select"),
        ] {
            let all = colours(language, code);
            let has = |(says, color): &(String, _)| says.trim() == word && *color == keyword;
            assert!(all.iter().any(has), "{language}: {all:?}");
        }
        for (language, code) in [
            ("json", "{\"a\": 1}"),
            ("toml", "a = 1"),
            ("yaml", "a: 1"),
            ("html", "<p>a</p>"),
            ("css", ".a { color: red; }"),
            ("md", "# a"),
        ] {
            let all = colours(language, code);
            assert!(
                all.iter().any(|(_, color)| *color != theme.ink),
                "{language}: {all:?}"
            );
        }
        let [removed, added] =
            ["Removed", "Added"].map(|name| Look::of_group(name, &theme).color.unwrap());
        let diff = colours("diff", "-a\n+b");
        let diff: Vec<_> = diff
            .iter()
            .map(|(says, color)| (&says[..], *color))
            .collect();
        assert_eq!(
            diff,
            [("-", removed), ("a", removed), ("+", added), ("b", added)]
        );
        assert_eq!(colours("", "let a = 1;"), []);
    }
}
