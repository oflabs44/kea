//! The look of a highlight: by what it means, in the colours of the theme. Neovim says which groups a
//! highlight is made of (`:help ui-hlstate`), and each group has a role here. Only a group that has none
//! keeps the look that Neovim gave it.
//!
//! Adapted from Kea v1 (`src/theme.rs` and `src/cells.rs`, see `NOTICE.md`).

use kea_client::Highlight;
use kea_client::look::CurrentLine;
use kea_client::theme::{self, BLUE, Behind, CONTRAST, YELLOW, mix};
use kea_nvim::screen::Screen;
use kea_nvim::{Value, field};
use kea_term::{Rgb, Underline};

use super::gutter::{Part, Sign};
use crate::files::File;
use crate::theme::Theme;

/// How the line with the cursor looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThisLine {
    /// It has a band, and its number is bright.
    Banded,
    /// Only its number is bright, because text is selected.
    Numbered,
    /// As the other ones, because it slides out and the cursor is in another line now.
    Plain,
}

/// What a group is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Text, with nothing behind it.
    Plain,
    Comment,
    Variable,
    Keyword,
    Function,
    Type,
    String,
    Constant,
    /// Such as brackets, commas, and operators.
    Punctuation,
    Heading,
    /// The name of one, in a list of files.
    Folder,
    Link,
    LineNumber,
    /// The number of the line with the cursor.
    ThisLineNumber,
    /// What is not in the text, such as the signs for spaces.
    Faint,
    /// After the end of the file. Kea leaves it empty.
    Beyond,
    ThisLine,
    /// A word that is the same as the one under the cursor.
    Same,
    /// The parts of a text, such as Markdown. How strong it is comes from Neovim.
    Markup,
    Selection,
    Match,
    ThisMatch,
    /// The bracket that belongs to the one under the cursor.
    Pair,
    /// The first line of a closed fold.
    Fold,
    /// Columns that mark a width, and the places of a snippet.
    Column,
    Error,
    Warning,
    Information,
    Hint,
    Good,
    /// A line under the text, which keeps its colour.
    Under(Mark),
    Added,
    Changed,
    Removed,
    /// Behind the text of a diff.
    BehindAdded,
    BehindChanged,
    BehindRemoved,
    BehindChange,
    /// The line around a float.
    Frame,
    /// The chosen entry of a menu.
    Chosen,
    /// What was typed so far, in an entry of a menu.
    Typed,
    Thumb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Error,
    Warning,
    Information,
    Hint,
    Good,
}

impl Mark {
    pub fn color(self, theme: &Theme) -> Rgb {
        match self {
            Mark::Error => theme.failed,
            Mark::Warning => theme.terminal[YELLOW],
            Mark::Information => theme.terminal[BLUE],
            Mark::Hint => theme.quiet,
            Mark::Good => theme.done,
        }
    }
}

/// How the cells of a highlight look. What is not set comes from what is below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Look {
    pub color: Option<Rgb>,
    pub background: Option<Rgb>,
    pub line_color: Option<Rgb>,
    bold: Option<bool>,
    italic: Option<bool>,
    pub underline: Lines,
    /// Its background goes from one edge to the other: it means the whole row.
    pub is_band: bool,
    pub is_frame: bool,
    /// After the end of the file. Its text is not drawn.
    pub is_beyond: bool,
    /// Neovim mixes it with what is below, as a plugin does that makes the rest of the window dark.
    pub is_veil: bool,
    /// `None`: it is the text.
    pub part: Option<Part>,
    pub sign: Option<Sign>,
    /// The name of this file begins here, and its sign goes into the room before it (`files.lua`).
    pub file: Option<File>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lines {
    pub under: Underline,
    pub through: bool,
}

impl Default for Lines {
    fn default() -> Lines {
        Lines {
            under: Underline::None,
            through: false,
        }
    }
}

impl Look {
    pub fn is_bold(&self) -> bool {
        self.bold == Some(true)
    }

    pub fn is_italic(&self) -> bool {
        self.italic == Some(true)
    }

    /// The look of the highlight with this ID. 0 is plain text.
    pub fn of(id: u64, screen: &Screen, theme: &Theme, this: ThisLine) -> Look {
        let Some((attributes, info)) = screen.highlight(id) else {
            return Look::default();
        };
        let items = info.as_array().map(Vec::as_slice).unwrap_or_default();
        let given = |id| {
            let (attributes, _) = screen.highlight(id)?;
            Some(neovim(attributes, screen.default_colors(), theme))
        };
        let look = match items {
            [] => neovim(attributes, screen.default_colors(), theme),
            // The last one is on top.
            items => items.iter().fold(Look::default(), |below, item| {
                let name = |key| field(item, key).and_then(Value::as_str);
                // First what a part of Neovim's own screen is, and then what the setup made of it.
                let role = (name("ui_name").and_then(role)).or_else(|| role(name("hi_name")?));
                let part = (name("ui_name").and_then(part)).or_else(|| part(name("hi_name")?));
                let own = field(item, "id").and_then(Value::as_u64).unwrap_or(id);
                let look = match role {
                    Some(Role::ThisLine) if this != ThisLine::Banded => Look::default(),
                    Some(Role::ThisLineNumber) if this == ThisLine::Plain => {
                        Role::LineNumber.look(theme)
                    }
                    Some(role) if name("kind") != Some("terminal") => role.look(theme),
                    _ => given(own).unwrap_or_default(),
                };
                let sign = name("hi_name").and_then(Sign::of);
                Look { part, sign, ..look }.over(below)
            }),
        };
        let has = |key| field(attributes, key).and_then(Value::as_bool) == Some(true);
        let is_this = |item: &Value| {
            let name = field(item, "ui_name").and_then(Value::as_str);
            name.and_then(role) == Some(Role::ThisLine)
        };
        // Something else has its colour over the band, such as a diff. It is brighter there.
        let background = look.background.map(|color| {
            let is_lit = look.is_band && color != theme.selected;
            match this == ThisLine::Banded && is_lit && items.iter().any(is_this) {
                true => mix(theme.ink, color, 0.1),
                false => color,
            }
        });
        let mut underline = lines(attributes);
        if underline.under == Underline::Single && is_only_neovims(items, screen) {
            underline.under = Underline::None;
        }
        Look {
            background,
            color: match background {
                Some(behind) if matches!(look.part, None | Some(Part::Mark | Part::Folded)) => {
                    Some(readable(look.color.unwrap_or(theme.ink), behind, theme.ink))
                }
                _ => look.color,
            },
            underline,
            bold: look.bold.or(Some(has("bold"))),
            italic: look.italic.or(Some(has("italic"))),
            is_veil: field(attributes, "blend").and_then(Value::as_u64) > Some(0),
            file: (field(attributes, "url").and_then(Value::as_str))
                .and_then(|url| url.strip_prefix("kea-file:"))
                .map(File::at),
            ..look
        }
    }

    /// The look of a highlight that comes by its name alone, and not in the picture of an editor.
    pub fn named(highlight: &Highlight, theme: &Theme) -> Look {
        let look = Look::of_group(&highlight.name, theme);
        Look {
            bold: look.bold.or(highlight.bold.then_some(true)),
            italic: look.italic.or(highlight.italic.then_some(true)),
            underline: Lines {
                under: match highlight.underline {
                    true => Underline::Single,
                    false => Underline::None,
                },
                through: false,
            },
            ..look
        }
    }

    /// Without what Neovim has for it. Nothing, when Kea does not know the group.
    pub fn of_group(name: &str, theme: &Theme) -> Look {
        role(name).map_or_else(Look::default, |role| role.look(theme))
    }

    pub fn over(self, below: Look) -> Look {
        let covers = self.background.is_some();
        Look {
            color: self.color.or(below.color),
            background: self.background.or(below.background),
            line_color: self.line_color.or(below.line_color),
            bold: self.bold.or(below.bold),
            italic: self.italic.or(below.italic),
            is_band: self.is_band || (below.is_band && !covers),
            is_frame: self.is_frame || below.is_frame,
            is_beyond: self.is_beyond || below.is_beyond,
            part: self.part.or(below.part),
            sign: self.sign.or(below.sign),
            underline: match self.underline == Lines::default() {
                true => below.underline,
                false => self.underline,
            },
            ..self
        }
    }
}

/// In a diff, Neovim draws a line under the row with the cursor, as a highlight without a name. Kea has a band there.
/// `false`: a group has a line of its own too, such as that of a diagnostic, or there is none of Neovim's.
fn is_only_neovims(items: &[Value], screen: &Screen) -> bool {
    let has_name = |item: &&Value| {
        let name = |key| field(item, key).and_then(Value::as_str).unwrap_or_default();
        !(name("ui_name").is_empty() && name("hi_name").is_empty())
    };
    let is_under = |item: &Value| {
        let own = field(item, "id").and_then(Value::as_u64);
        let own = own.and_then(|id| screen.highlight(id));
        own.is_some_and(|(own, _)| lines(own).under == Underline::Single)
    };
    !items.iter().all(|item| has_name(&item)) && !items.iter().filter(has_name).any(is_under)
}

/// The lines come from Neovim: a group says there which kind it has.
fn lines(attributes: &Value) -> Lines {
    let has = |key| field(attributes, key).and_then(Value::as_bool) == Some(true);
    let kinds = [
        ("undercurl", Underline::Curly),
        ("underdouble", Underline::Double),
        ("underdotted", Underline::Dotted),
        ("underdashed", Underline::Dashed),
        ("underline", Underline::Single),
    ];
    let kind = kinds.into_iter().find(|(key, _)| has(key));
    Lines {
        under: kind.map_or(Underline::None, |(_, kind)| kind),
        through: has("strikethrough"),
    }
}

/// As Neovim gave it. Its own text colour and background are those of the theme.
fn neovim(attributes: &Value, default: Option<[i64; 3]>, theme: &Theme) -> Look {
    let [text, behind, _] = default.unwrap_or([-1; 3]);
    let color = |key| {
        let color = field(attributes, key).and_then(Value::as_i64)?;
        Some(match color {
            color if color == text => theme.ink,
            color if color == behind => theme.surface,
            color => {
                let [.., r, g, b] = color.to_be_bytes();
                [r, g, b]
            }
        })
    };
    let has = |key| field(attributes, key).and_then(Value::as_bool);
    let behind = color("background");
    // Alone, it is for a dark ground, as Neovim thinks that it has one.
    let ink = color("foreground").map(|ink| match theme.is_light() && behind.is_none() {
        true => readable(ink, theme.surface, theme.ink),
        false => ink,
    });
    let (ink, background) = match has("reverse") {
        Some(true) => (behind.or(Some(theme.surface)), ink.or(Some(theme.ink))),
        _ => (ink, behind),
    };
    Look {
        color: ink,
        // The same as nothing, also in a float.
        background: background.filter(|color| *color != theme.surface),
        line_color: color("special"),
        bold: has("bold"),
        italic: has("italic"),
        ..Look::default()
    }
}

/// The colour, or one nearer to `ink` that one can read there.
pub fn readable(color: Rgb, behind: Rgb, ink: Rgb) -> Rgb {
    // On a light colour, such as that of a match, the ink is no better.
    theme::readable(color, ink, &[behind], CONTRAST).unwrap_or(color)
}

/// Of a part of Neovim's own screen.
fn part(name: &str) -> Option<Part> {
    Some(match name {
        "SignColumn" | "CursorLineSign" => Part::Sign,
        "LineNr" | "LineNrAbove" | "LineNrBelow" | "CursorLineNr" => Part::Number,
        "FoldColumn" | "CursorLineFold" => Part::Fold,
        "NonText" => Part::Mark,
        "Folded" => Part::Folded,
        "LspInlayHint" => Part::Hint,
        "DiagnosticVirtualTextError" => Part::Words(Mark::Error),
        "DiagnosticVirtualTextWarn" => Part::Words(Mark::Warning),
        "DiagnosticVirtualTextInfo" => Part::Words(Mark::Information),
        "DiagnosticVirtualTextHint" => Part::Words(Mark::Hint),
        "KeaComment" | "KeaCommentFirst" | "KeaCommentGone" | "KeaCommentGoneFirst" => {
            Part::Comment {
                begins: name.ends_with("First"),
                is_gone: name.contains("Gone"),
            }
        }
        _ => return None,
    })
}

impl Role {
    fn look(self, theme: &Theme) -> Look {
        let code = &theme.code;
        let text = |color| Look {
            color: Some(color),
            bold: Some(false),
            italic: Some(false),
            ..Look::default()
        };
        let strong = |color| Look {
            bold: Some(true),
            ..text(color)
        };
        let behind = |color| Look {
            background: Some(color),
            ..Look::default()
        };
        let tint = |what| behind(theme.behind(what));
        let (yellow, blue) = (theme.terminal[YELLOW], theme.terminal[BLUE]);
        let band = |look| Look {
            is_band: true,
            ..look
        };
        let quieter = theme.faint();
        match self {
            Role::Plain => text(theme.ink),
            Role::Comment => text(code.comment),
            Role::Variable => text(code.variable),
            Role::Keyword => text(code.keyword),
            Role::Function => text(code.function),
            Role::Type => text(code.kind),
            Role::String => text(code.string),
            Role::Constant => text(code.constant),
            Role::Punctuation => text(mix(theme.ink, theme.quiet, 0.5)),
            Role::Heading => strong(code.function),
            Role::Folder => strong(theme.ink),
            Role::Link => text(code.function),
            Role::LineNumber | Role::Faint => text(quieter),
            Role::Beyond => Look {
                is_beyond: true,
                ..text(quieter)
            },
            Role::ThisLineNumber if !super::marks_number(theme.current_line) => text(quieter),
            Role::ThisLineNumber => text(theme.ink),
            Role::ThisLine
                if matches!(theme.current_line, CurrentLine::None | CurrentLine::Gutter) =>
            {
                Look::default()
            }
            Role::ThisLine | Role::Chosen => Look {
                is_band: true,
                ..behind(theme.selected)
            },
            Role::Same => tint(Behind::Same),
            Role::Markup => Look::default(),
            Role::Selection => tint(Behind::Selection),
            Role::Match => tint(Behind::Found),
            Role::ThisMatch => Look {
                background: Some(yellow),
                ..text(theme.surface)
            },
            Role::Pair => Look {
                bold: Some(true),
                ..tint(Behind::Pair)
            },
            // Its chip and its chevron say it. With a band, many of them are one block of colour.
            Role::Fold => text(theme.quiet),
            Role::Column => Look {
                is_band: true,
                background: Some(mix(theme.selected, theme.surface, 0.5)),
                ..text(theme.quiet)
            },
            Role::Error => text(theme.failed),
            Role::Warning => text(yellow),
            Role::Information => text(blue),
            Role::Hint => text(theme.quiet),
            Role::Good => text(theme.done),
            Role::Under(mark) => Look {
                line_color: Some(mark.color(theme)),
                ..Look::default()
            },
            Role::Added => text(theme.done),
            Role::Changed => text(yellow),
            Role::Removed => text(theme.failed),
            Role::BehindAdded => band(tint(Behind::Added)),
            Role::BehindChanged => band(tint(Behind::Changed)),
            Role::BehindRemoved => band(tint(Behind::Removed)),
            Role::BehindChange => band(tint(Behind::Change)),
            Role::Frame => Look {
                is_frame: true,
                ..text(theme.quiet)
            },
            Role::Typed => strong(theme.active),
            Role::Thumb => behind(theme.line),
        }
    }
}

/// The role of a group, from the nearest one that has one: `@keyword.function.rust` is as
/// `@keyword.function`, and that as `@keyword`. `None`: Kea does not know it.
pub fn role(name: &str) -> Option<Role> {
    let mut name = name;
    loop {
        if let Some(role) = known(name) {
            return Some(role);
        }
        // What a language server says of a word is called as in Tree-sitter.
        if let Some(rest) = name.strip_prefix("@lsp.type.") {
            return known(&format!("@{}", rest.split('.').next().unwrap_or(rest)));
        }
        name = name.strip_prefix('@').and(name.rsplit_once('.'))?.0;
    }
}

fn known(name: &str) -> Option<Role> {
    for begin in ["Diagnostic", "GitSigns", "MiniDiffSign"] {
        if let Some(rest) = name.strip_prefix(begin) {
            return mark(rest);
        }
    }
    Some(match name {
        "Normal" | "NormalNC" | "NormalFloat" | "MsgArea" | "SignColumn" | "Pmenu"
        | "PmenuKind" | "PmenuExtra" | "PmenuSbar" | "ModeMsg" | "WinBar" | "StatusLine"
        | "TabLineSel" | "@none" => Role::Plain,
        "Identifier" | "@variable" | "@property" | "@parameter" => Role::Variable,
        "Comment" | "SpecialComment" | "@comment" | "Conceal" | "WinBarNC" | "StatusLineNC"
        | "TabLine" | "TabLineFill" | "@markup.quote" => Role::Comment,
        "Statement" | "Conditional" | "Repeat" | "Label" | "Keyword" | "Exception" | "Include"
        | "StorageClass" | "PreProc" | "Define" | "PreCondit" | "@keyword" | "@label"
        | "@variable.builtin" | "@modifier" => Role::Keyword,
        "Function" | "Macro" | "Directory" | "@function" | "@method" | "@macro" | "@attribute"
        | "@decorator" => Role::Function,
        "Type" | "Structure" | "Typedef" | "@type" | "@module" | "@namespace" | "@constructor"
        | "@class" | "@struct" | "@enum" | "@interface" | "@typeParameter" | "Tag" | "@tag" => {
            Role::Type
        }
        "String" | "Character" | "@string" | "@character" | "@markup.raw" => Role::String,
        "Constant" | "Number" | "Boolean" | "Float" | "SpecialChar" | "Debug" | "@constant"
        | "Special" | "@number" | "@boolean" | "@string.escape" | "@string.regexp"
        | "@string.special" | "@character.special" | "@enumMember" => Role::Constant,
        "@markup" => Role::Markup,
        "Operator" | "Delimiter" | "@operator" | "@punctuation" | "@constructor.lua"
        | "@tag.delimiter" => Role::Punctuation,
        "OilDir" => Role::Folder,
        "Title" | "FloatTitle" | "@markup.heading" => Role::Heading,
        "Underlined" | "@markup.link" | "@string.special.url" => Role::Link,
        "LineNr" | "LineNrAbove" | "LineNrBelow" | "FoldColumn" | "CursorLineFold" => {
            Role::LineNumber
        }
        "CursorLineNr" => Role::ThisLineNumber,
        "EndOfBuffer" => Role::Beyond,
        "NonText" | "Whitespace" | "SpecialKey" | "WinSeparator" | "VertSplit" | "MsgSeparator" => {
            Role::Faint
        }
        "CursorLine" => Role::ThisLine,
        "LspReferenceText" | "LspReferenceRead" | "LspReferenceWrite" | "LspReferenceTarget" => {
            Role::Same
        }
        "LspInlayHint" | "LspCodeLens" | "LspCodeLensSeparator" | "ComplMatchIns" => Role::Comment,
        "SnippetTabstop" | "SnippetTabstopActive" => Role::Column,
        "Visual" | "VisualNOS" => Role::Selection,
        "Search" | "Substitute" => Role::Match,
        "IncSearch" | "CurSearch" => Role::ThisMatch,
        "MatchParen" => Role::Pair,
        "Folded" => Role::Fold,
        "KeaCommented" => Role::Same,
        "ColorColumn" | "CursorColumn" => Role::Column,
        "Error" | "ErrorMsg" | "StderrMsg" | "@comment.error" => Role::Error,
        "Todo" | "WarningMsg" | "@comment.warning" | "@comment.todo" => Role::Warning,
        "@comment.note" => Role::Information,
        "MoreMsg" | "Question" | "OkMsg" => Role::Good,
        "SpellBad" => Role::Under(Mark::Error),
        "SpellCap" => Role::Under(Mark::Warning),
        "SpellRare" => Role::Under(Mark::Hint),
        "SpellLocal" => Role::Under(Mark::Information),
        "Added" | "@diff.plus" => Role::Added,
        "Changed" | "@diff.delta" => Role::Changed,
        "Removed" | "@diff.minus" => Role::Removed,
        "DiffAdd" => Role::BehindAdded,
        "DiffChange" => Role::BehindChanged,
        "DiffDelete" => Role::BehindRemoved,
        "DiffText" | "DiffTextAdd" => Role::BehindChange,
        "FloatBorder" | "PmenuBorder" => Role::Frame,
        "FloatFooter" => Role::Comment,
        "PmenuSel" | "PmenuKindSel" | "PmenuExtraSel" | "WildMenu" | "QuickFixLine" => Role::Chosen,
        "PmenuMatch" | "PmenuMatchSel" | "LspSignatureActiveParameter" => Role::Typed,
        "PmenuThumb" => Role::Thumb,
        _ => return None,
    })
}

/// Of a diagnostic, or a sign of Git: what comes after its first word.
fn mark(rest: &str) -> Option<Role> {
    let is_under = rest.starts_with("Underline");
    let is = |word: &str| rest.contains(word);
    let mark = if is("Error") {
        Mark::Error
    } else if is("Warn") {
        Mark::Warning
    } else if is("Info") {
        Mark::Information
    } else if is("Hint") {
        Mark::Hint
    } else if is("Ok") {
        Mark::Good
    } else {
        return Some(match rest {
            "Unnecessary" => Role::Comment,
            "Deprecated" => Role::Under(Mark::Hint),
            _ if is("Add") => Role::Added,
            _ if is("Change") => Role::Changed,
            _ if is("Delete") => Role::Removed,
            _ => return None,
        });
    };
    Some(match (is_under, mark) {
        (true, mark) => Role::Under(mark),
        (false, Mark::Error) => Role::Error,
        (false, Mark::Warning) => Role::Warning,
        (false, Mark::Information) => Role::Information,
        (false, Mark::Hint) => Role::Hint,
        (false, Mark::Good) => Role::Good,
    })
}

#[cfg(test)]
mod tests {
    use kea_client::theme::contrast;

    use super::*;

    /// A group with this name, as the highlight 1. `gives`: the look that Neovim gave it.
    fn look(info: &[(&str, &str)], gives: &[(&str, Value)], theme: &Theme) -> Look {
        let map = |fields: Vec<(&str, Value)>| {
            Value::Map(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
        };
        let item = |(k, v): &(&str, &str)| map(vec![(*k, (*v).into())]);
        // Those with a kind are of one item.
        let items = match info[0].0 {
            "kind" => vec![map(info.iter().map(|(k, v)| (*k, (*v).into())).collect())],
            _ => info.iter().map(item).collect(),
        };
        let define = Value::Array(vec![
            "hl_attr_define".into(),
            Value::Array(vec![
                1.into(),
                map(gives.to_vec()),
                map(Vec::new()),
                Value::Array(items),
            ]),
        ]);
        let mut screen = Screen::default();
        screen.redraw(&[define]);
        Look::of(1, &screen, theme, ThisLine::Banded)
    }

    #[test]
    fn a_group_has_the_role_of_the_nearest_one_that_kea_knows() {
        for (name, is) in [
            ("@keyword.function.rust", Some(Role::Keyword)),
            ("@string.escape.lua", Some(Role::Constant)),
            ("@string.documentation", Some(Role::String)),
            ("@lsp.type.function.rust", Some(Role::Function)),
            ("@lsp.type.unknown.rust", None),
            ("DiagnosticVirtualTextWarn", Some(Role::Warning)),
            ("DiagnosticUnderlineError", Some(Role::Under(Mark::Error))),
            ("GitSignsAdd", Some(Role::Added)),
            ("DevIconRs", None),
            ("@markup.strong", Some(Role::Markup)),
            ("@constructor.lua", Some(Role::Punctuation)),
            // It ends like a known one, and is a group of a plugin.
            ("Plugin.Comment", None),
        ] {
            assert_eq!(role(name), is, "{name}");
        }
    }

    #[test]
    fn the_line_with_the_cursor_is_a_brighter_band_in_a_diff_and_not_a_line_under_it() {
        let theme = Theme::default();
        let under = [("underline", Value::from(true))];
        let diff = ("ui_name", "DiffAdd");
        let other = look(&[diff], &[], &theme);
        let this = look(
            &[("ui_name", "CursorLine"), diff, ("ui_name", "")],
            &under,
            &theme,
        );
        assert_eq!(this.underline.under, Underline::None);
        assert!(this.is_band && this.background != other.background);
        // A line of a group stays.
        let link = look(&[("ui_name", "CursorLine"), diff], &under, &theme);
        assert_eq!(link.underline.under, Underline::Single);
    }

    #[test]
    fn a_known_group_has_the_colours_of_the_theme_and_an_unknown_one_those_of_neovim() {
        let theme = Theme::default();
        let red = [("foreground", Value::from(0xff0000)), ("bold", true.into())];
        let known = look(&[("kind", "syntax"), ("hi_name", "Comment")], &red, &theme);
        assert_eq!((known.color, known.is_bold()), (Some(theme.quiet), false));
        let unknown = look(&[("kind", "ui"), ("hi_name", "DevIconRs")], &red, &theme);
        assert_eq!(
            (unknown.color, unknown.is_bold()),
            (Some([255, 0, 0]), true)
        );
        // The part of the screen says more than what the setup put there.
        let info = [
            ("kind", "ui"),
            ("ui_name", "CursorLine"),
            ("hi_name", "DevIconRs"),
        ];
        assert!(look(&info, &red, &theme).is_band);
        // What runs in a terminal of Neovim has its own colours.
        let info = [("kind", "terminal"), ("hi_name", "Comment")];
        assert_eq!(look(&info, &red, &theme).color, Some([255, 0, 0]));
        // Neovim alone says what is bold in Markdown.
        let strong = [("bold", true.into())];
        let strong = look(&[("hi_name", "@markup.strong")], &strong, &theme);
        assert_eq!((strong.color, strong.is_bold()), (None, true));
        // Turned round, a colour that is not set is still one.
        let reverse = [("reverse", true.into())];
        let turned = look(&[("hi_name", "Mine")], &reverse, &theme);
        assert_eq!(
            (turned.color, turned.background),
            (Some(theme.surface), Some(theme.ink))
        );
    }

    #[test]
    fn a_light_theme_makes_a_colour_of_neovim_darker_but_not_on_a_ground_of_its_own() {
        let (light, _) = kea_client::theme::read(std::path::Path::new("/none"), "kea-light");
        let theme = Theme::new(&kea_client::Settings::default(), light.unwrap());
        let gives = |keys: &[(&'static str, i64)]| -> Vec<_> {
            keys.iter()
                .map(|(key, color)| (*key, Value::from(*color)))
                .collect()
        };
        let mine = [("kind", "ui"), ("hi_name", "Mine")];
        let alone = look(&mine, &gives(&[("foreground", 0xffff00)]), &theme);
        assert!(contrast(alone.color.unwrap(), theme.surface) >= CONTRAST);
        let pair = gives(&[("foreground", 0xffffff), ("background", 0x005f87)]);
        let own = look(&mine, &pair, &theme);
        assert_eq!(
            (own.color, own.background),
            (Some([255; 3]), Some([0, 0x5f, 0x87]))
        );
    }

    #[test]
    fn one_can_read_every_colour_of_code_on_every_background() {
        let theme = Theme::default();
        let words = [
            "Comment",
            "Keyword",
            "Function",
            "Type",
            "String",
            "Constant",
            "Delimiter",
            "ErrorMsg",
            "WarningMsg",
            "DiagnosticInfo",
            "DiagnosticHint",
            "Added",
            "NonText",
        ];
        let behind = [
            "CursorLine",
            "Visual",
            "Search",
            "CurSearch",
            "MatchParen",
            "DiffAdd",
            "DiffChange",
            "DiffDelete",
            "DiffText",
            "LspReferenceText",
            "PmenuSel",
            "ColorColumn",
        ];
        for word in words {
            for behind in behind {
                let look = look(&[("hi_name", word), ("hi_name", behind)], &[], &theme);
                let (color, on) = (look.color.unwrap(), look.background.unwrap());
                assert!(contrast(color, on) >= CONTRAST, "{word} on {behind}");
            }
        }
        // Kea's own quiet words, also on a chosen row.
        for behind in [theme.surface, theme.floats, theme.selected] {
            assert!(contrast(theme.quiet, behind) >= CONTRAST);
        }
        let number = |name| look(&[("ui_name", name)], &[], &theme).color.unwrap();
        assert!(contrast(number("LineNr"), theme.surface) >= 3.0);
        assert!(contrast(number("CursorLineNr"), theme.selected) >= CONTRAST);
    }
}
