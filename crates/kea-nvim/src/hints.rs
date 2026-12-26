//! What can follow the keys of a command that is not whole, such as `g`. Neovim answers nothing while it waits for the
//! rest, so `editor.lua` sends its mappings before, and [`Hints::args`] looks into them on the server. Neovim gets each
//! key as before: this only reads what it says about them (`msg_showcmd`).

use std::collections::{BTreeMap, BTreeSet};

use rmpv::Value;

use crate::card::{list, text};

/// The event that a client gets: each [`Hint`] as `[keys, says, is_quiet]`.
pub(crate) const HINTS: &str = "kea_hints";
/// The mappings of the person and of plugins, each `[mode, keys, says, kind]`. `kind` is `bare` when `says` is only the
/// command. `editor.lua` sends it.
pub const KEYS: &str = "kea_keys";

const REGISTERS: &str = "\"|Last copied or deleted  0|Last copied  +|Clipboard  *|Selection  -|Last small delete
    _|Nowhere  /|Last search  .|Last typed text  :|Last command  %|Name of the file  =|Result of a sum";
const MARKS: &str = "'|Before the last jump  `|Before the last jump  .|Last change  ^|Last typed text
    \"|Where you left the file  [|Begin of the last change  ]|End of the last change  <lt>|Begin of the selection
    >|End of the selection";
const OBJECTS: &str =
    "w|Word  W|Word with its signs  s|Sentence  p|Paragraph  t|Tag  b ( )|In ( )  B { }|In { }
    [ ]|In [ ]  <lt> >|In < >  \"|In \" \"  '|In ' '  `|In ` `";

/// The keys of Neovim itself that people use: in which modes, after which keys, and what then follows. Those of Kea's
/// panes and tabs are here too.
const BUILT_IN: [(&str, &str, &str); 14] = [
    ("nxo", "g", "g|First line  e|End of the word before  _|Last letter of the line
        j|Down, also in a long line  k|Up, also in a long line"),
    ("nx", "g", "J|Join lines without a space  u|To small letters  U|To capital letters  ~|Swap small and capital
        q|Break lines at the width  v|Select the last selection again"),
    ("n", "g", "d|Where it is defined, in this function  D|Where it is defined, in this file  f|Open the file at the cursor
        i|Write where you last wrote  ;|Change before  ,|Next change  &|Last replace, everywhere
        a|What the letter is"),
    ("nx", "z", "z|Line to the middle  t|Line to the top  b|Line to the bottom  a|Open or close the fold  o|Open the fold
        c|Close the fold  R|Open all folds  M|Close all folds  f|Make a fold  d|Delete the fold  =|Fix the spelling
        g|The word is right  w|The word is wrong  h|Scroll left  l|Scroll right"),
    ("nxo", "z", "j|Next fold  k|Fold before"),
    ("nx", "<C-W>", "h j k l|Move between panes  w|Next pane  W|Previous pane  p|Pane before  t|First pane  b|Last pane
        s|Split  v|Split to the side  n|New text  ^|Split with the file before  q c|Close  o|Close the others
        x|Change places  H J K L|Move the pane to the edge  =|Same size for all  +|Higher  -|Lower  >|Wider
        <lt>|Narrower  _|As high as it can be  <Bar>|As wide as it can be"),
    ("nxo", "[", "[|Section before  (|Open ( before  {|Open { before  c|Change before  s|Wrong word before
        z|Begin of the fold"),
    ("nxo", "]", "]|Next section  )|Next open )  }|Next open }  c|Next change  s|Next wrong word  z|End of the fold"),
    ("nx", "\"", REGISTERS),
    ("i", "<C-R>", REGISTERS),
    ("nxo", "'", MARKS),
    ("nxo", "`", MARKS),
    ("xo", "i", OBJECTS),
    ("xo", "a", OBJECTS),
];

/// After them comes a movement.
const OPERATORS: [&str; 15] = [
    "d", "c", "y", "<lt>", ">", "=", "!", "gu", "gU", "g~", "g?", "gq", "gw", "g@", "zf",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Hint {
    /// Such as `ctrl+w`, or more than one that do the same.
    pub keys: String,
    /// `+3`: so many keys can follow this one.
    pub says: String,
    /// Nobody wrote what it does, so this is its command.
    pub is_quiet: bool,
}

impl Hint {
    pub(crate) fn read(args: &[Value]) -> Vec<Hint> {
        let hints = args.iter().map(|hint| Hint {
            keys: part(hint, 0),
            says: part(hint, 1),
            is_quiet: list(Some(hint)).get(2).and_then(Value::as_bool) == Some(true),
        });
        hints.collect()
    }

    fn args(self) -> Value {
        Value::Array(vec![
            self.keys.into(),
            self.says.into(),
            self.is_quiet.into(),
        ])
    }
}

fn part(value: &Value, at: usize) -> String {
    text(list(Some(value)).get(at)).unwrap_or_default()
}

/// On the server. All keys are as `keytrans()` writes them: `<C-W>` is one, and a `<` is `<lt>`.
#[derive(Debug, Default)]
pub(crate) struct Hints {
    /// Those of [`KEYS`]. `None`: the person wants no hints, or Neovim did not send them yet.
    mappings: Option<Vec<Value>>,
    now: String,
    /// The keys at the last `flush`.
    drawn: String,
    /// Neovim waited long enough for a mapping, and takes the keys as its own now. Then it says them again.
    is_over: bool,
}

impl Hints {
    pub(crate) fn takes(&mut self, args: &[Value]) {
        self.mappings = Some(list(args.first()).to_vec());
    }

    /// Neovim says these keys now.
    pub(crate) fn typed(&mut self, keys: &str) {
        self.is_over = keys == self.drawn && (self.is_over || keys != self.now);
        keys.clone_into(&mut self.now);
    }

    pub(crate) fn flush(&mut self) {
        self.drawn.clone_from(&self.now);
    }

    /// What can follow, for a client. `mode`: as in `mode_change`.
    pub(crate) fn args(&self, mode: &str) -> Vec<Value> {
        let mode = match mode {
            "insert" | "replace" => "i",
            mode if mode.starts_with("visual") => "x",
            _ => "n",
        };
        let typed = as_written(&self.now);
        let keys = without_count(&typed);
        let Some(mappings) = &self.mappings else {
            return Vec::new();
        };
        // There, a letter is text.
        if keys.is_empty() || mode == "i" && !keys.starts_with("<C-") {
            return Vec::new();
        }
        let mut all = All::new();
        let mut look = |mode: &str, typed: &str| {
            for (modes, before, rows) in BUILT_IN {
                if modes.contains(mode) && typed == before {
                    let rows = rows.lines().flat_map(|line| line.trim().split("  "));
                    for (keys, says) in rows.filter_map(|row| row.split_once('|')) {
                        keys.split(' ')
                            .for_each(|key| add(&mut all, key, says, false));
                    }
                }
            }
            for mapping in mappings.iter().filter(|_| !self.is_over) {
                if part(mapping, 0) == mode
                    && let Some(rest) = part(mapping, 1).strip_prefix(typed)
                {
                    add(
                        &mut all,
                        rest,
                        &part(mapping, 2),
                        part(mapping, 3) == "bare",
                    );
                }
            }
        };
        look(mode, keys);
        let moves = OPERATORS
            .iter()
            .filter_map(|operator| keys.strip_prefix(operator));
        if let Some(keys) = moves
            .map(without_count)
            .find(|keys| mode == "n" && !keys.is_empty())
        {
            look("o", keys);
        }
        rows(all).into_iter().map(Hint::args).collect()
    }
}

/// By its place in the list: letters first, each small one before its capital one, then signs, then the others.
type All = BTreeMap<(u8, String, bool, String), Next>;

/// A key that can follow: what it does, and the keys after it.
#[derive(Default)]
struct Next {
    does: Option<(String, bool)>,
    more: BTreeSet<String>,
}

fn add(all: &mut All, keys: &str, says: &str, is_quiet: bool) {
    let (key, more) = first(keys);
    if key.is_empty() {
        return;
    }
    let key = name(key);
    let is_one = key.chars().count() == 1;
    let class = if !is_one {
        2
    } else {
        u8::from(!key.chars().all(char::is_alphabetic))
    };
    let small = key.to_lowercase();
    let next = all
        .entry((class, small.clone(), small != key, key))
        .or_default();
    match first(more).0 {
        "" => next.does = Some((says.to_owned(), is_quiet)),
        second => drop(next.more.insert(second.to_owned())),
    }
}

fn rows(all: All) -> Vec<Hint> {
    let mut rows: Vec<Hint> = Vec::new();
    for ((.., key), next) in all {
        let (mut says, is_quiet) = next.does.unwrap_or_default();
        if !next.more.is_empty() {
            says = format!("{says} +{}", next.more.len()).trim().to_owned();
        } else if let Some(same) = rows.iter_mut().find(|row| row.says == says) {
            same.keys = format!("{} {key}", same.keys);
            continue;
        }
        rows.push(Hint {
            keys: key,
            says,
            is_quiet,
        });
    }
    rows
}

/// Without the number and the register before a command.
fn without_count(keys: &str) -> &str {
    let keys = keys.trim_start_matches(|c: char| c.is_ascii_digit());
    let after = keys.strip_prefix('"').map(|register| first(register).1);
    after
        .filter(|rest| !rest.is_empty())
        .map_or(keys, without_count)
}

/// The keys that Neovim shows, as Kea writes them: `ctrl+w`, or `space f`. Nothing when a key is there that Neovim shows
/// only as raw bytes, such as `<80>k5` for F5.
pub fn as_shown(shown: &str) -> String {
    let written = as_written(shown.trim());
    let mut rest = &written[..];
    let keys = std::iter::from_fn(|| {
        let (key, after) = first(rest);
        rest = after;
        (!key.is_empty()).then(|| name(key))
    });
    let keys: Vec<_> = keys.collect();
    let is_plain = keys.iter().all(|key| key.chars().count() == 1);
    match shown.contains("<80>") {
        true => String::new(),
        false => keys.join(if is_plain { "" } else { " " }),
    }
}

/// The first key, and the others.
fn first(keys: &str) -> (&str, &str) {
    let special = keys.starts_with('<').then(|| keys.find('>')).flatten();
    let end = special.map(|end| end + 1);
    keys.split_at(end.unwrap_or(keys.chars().next().map_or(0, char::len_utf8)))
}

/// Neovim shows a half-typed command with `^W` and `<20>`.
fn as_written(shown: &str) -> String {
    let keys = shown.replace("<20>", " ").replace('<', "<lt>");
    let keys = keys.replace(' ', "<Space>").replace("^I", "<Tab>");
    let mut keys = keys.replace("^M", "<CR>");
    while let Some(at) = keys.find('^').filter(|at| at + 1 < keys.len()) {
        let end = at + 1 + first(&keys[at + 1..]).0.len();
        keys = format!("{}<C-{}>{}", &keys[..at], &keys[at + 1..end], &keys[end..]);
    }
    keys
}

/// A key as Kea writes it, such as `ctrl+w`.
fn name(key: &str) -> String {
    let Some(key) = key.strip_prefix('<').and_then(|key| key.strip_suffix('>')) else {
        return key.to_owned();
    };
    let (modifiers, key) = match key.strip_suffix('-').unwrap_or(key).rfind('-') {
        Some(at) => key.split_at(at + 1),
        None => ("", key),
    };
    let modifiers = modifiers.replace("C-", "ctrl+").replace("S-", "shift+");
    let modifiers = modifiers.replace("M-", "alt+").replace("D-", "super+");
    let key = match key {
        "lt" => "<",
        "Bar" => "|",
        "Bslash" => "\\",
        "CR" => "enter",
        "Esc" => "escape",
        "BS" => "backspace",
        "Del" => "delete",
        key => &key.to_lowercase(),
    };
    modifiers + key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_typed_keys_are_written_as_kea_writes_keys() {
        for (shown, keys) in [
            ("<20>", "space"),
            ("<20>f", "space f"),
            ("^W", "ctrl+w"),
            ("\"a2d", "\"a2d"),
            ("<<20>", "< space"),
            ("<20><80>k5", ""),
        ] {
            assert_eq!(as_shown(shown), keys);
        }
    }
}
