//! A theme: a colour for each role, from a file. A file needs few of them, and the others are made from those here. So
//! the window and the commands never differ.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};

use serde::Serialize;
use toml::Spanned;
use toml::de::{DeTable, DeValue};

use crate::settings::check_name;

pub mod ground;

use ground::Grounds;

pub type Rgb = [u8; 3];

#[derive(Debug, Clone, PartialEq, Hash, Serialize)]
pub struct Colours {
    pub surface: Rgb,
    pub ink: Rgb,
    pub active: Rgb,
    pub tint: Rgb,
    pub selected: Rgb,
    pub line: Rgb,
    pub floats: Rgb,
    pub sidebar: Rgb,
    pub selection: Rgb,
    pub quiet: Rgb,
    pub needs_you: Rgb,
    pub done: Rgb,
    pub failed: Rgb,
    pub warning: Rgb,
    pub info: Rgb,
    pub cursor: Rgb,
    pub mode: Mode,
    pub code: Code,
    /// The 16 colours that programs name, in their order.
    pub terminal: [Rgb; 16],
}

/// The word in the footer for the mode of an editor.
#[derive(Debug, Clone, PartialEq, Hash, Serialize)]
pub struct Mode {
    pub normal: Rgb,
    pub insert: Rgb,
    pub visual: Rgb,
    pub replace: Rgb,
    pub command: Rgb,
    pub terminal: Rgb,
}

#[derive(Debug, Clone, PartialEq, Hash, Serialize)]
pub struct Code {
    pub comment: Rgb,
    pub variable: Rgb,
    pub keyword: Rgb,
    pub function: Rgb,
    pub kind: Rgb,
    pub string: Rgb,
    pub constant: Rgb,
}

/// The colours of the terminal, by their places.
pub const YELLOW: usize = 3;
pub const BLUE: usize = 4;

/// Each colour as a file has it, and what it is for. The first three must be there.
pub const ROLES: [(&str, &str); 45] = [
    ("surface", "behind everything"),
    ("ink", "text"),
    ("active", "what is chosen or active, and keys"),
    ("tint", "mixed into the grounds of rows, cards, and fields"),
    ("selected", "behind the line of the cursor"),
    ("line", "between the parts"),
    ("floats", "behind what floats, brighter than the surface"),
    ("sidebar", "behind the sidebar"),
    ("selection", "behind selected text"),
    ("quiet", "text that is not important now"),
    ("needs_you", "an agent that waits for you"),
    ("done", "good, and what is added"),
    ("failed", "errors, and what is removed"),
    ("warning", "warnings of the code"),
    ("info", "information about the code"),
    ("cursor", "the cursor"),
    ("mode.normal", "the mode of an editor, in its header"),
    ("mode.insert", ""),
    ("mode.visual", "also select"),
    ("mode.replace", ""),
    ("mode.command", ""),
    ("mode.terminal", ""),
    ("code.comment", ""),
    ("code.variable", ""),
    ("code.keyword", ""),
    ("code.function", ""),
    ("code.kind", "types"),
    ("code.string", ""),
    ("code.constant", "numbers and other fixed values"),
    ("terminal.black", ""),
    ("terminal.red", ""),
    ("terminal.green", ""),
    ("terminal.yellow", "also changes, and found text"),
    ("terminal.blue", ""),
    ("terminal.magenta", ""),
    ("terminal.cyan", ""),
    ("terminal.white", "text, so it is dark in a light theme"),
    ("terminal.bright_black", ""),
    ("terminal.bright_red", ""),
    ("terminal.bright_green", ""),
    ("terminal.bright_yellow", ""),
    ("terminal.bright_blue", ""),
    ("terminal.bright_magenta", ""),
    ("terminal.bright_cyan", ""),
    ("terminal.bright_white", ""),
];

const DARK: &str = include_str!("../themes/kea-dark.toml");
const LIGHT: &str = include_str!("../themes/kea-light.toml");

/// Those that come with Kea. The first one is the look without a setting.
pub const SHIPPED: [(&str, &str); 5] = [
    ("kea-dark", DARK),
    ("kea-light", LIGHT),
    ("one-dark-pro", include_str!("../themes/one-dark-pro.toml")),
    ("opencode", include_str!("../themes/opencode.toml")),
    (
        "opencode-light",
        include_str!("../themes/opencode-light.toml"),
    ),
];

/// What a file says itself.
#[derive(Default)]
struct Written {
    from: Option<String>,
    colours: BTreeMap<&'static str, Rgb>,
    /// Each colour that Kea does not know, with its line.
    unknown: Vec<String>,
}

/// What came of reading a theme.
pub struct Read {
    /// An error is for a person, and names the file.
    pub colours: Result<Colours, String>,
    /// Each file that it is made of, also one that is not there.
    pub files: Vec<PathBuf>,
    /// The colours in them that Kea does not know: from a newer Kea, or a typing error. They change nothing.
    pub unknown: Vec<String>,
}

/// The theme with this name. A file of the person wins over one of Kea.
pub fn read(folder: &Path, name: &str) -> Read {
    let (mut files, mut unknown) = (Vec::new(), Vec::new());
    let colours = follow(folder, name, &mut files, &mut unknown).and_then(|all| {
        made(&all).map_err(|role| {
            format!("themes/{name}.toml: it needs '{role}', such as {role} = \"#1b1f18\"")
        })
    });
    Read {
        colours,
        files,
        unknown,
    }
}

/// What the theme and all that it starts from say. The nearest one wins.
fn follow(
    folder: &Path,
    name: &str,
    files: &mut Vec<PathBuf>,
    unknown: &mut Vec<String>,
) -> Result<BTreeMap<&'static str, Rgb>, String> {
    let mut all = BTreeMap::new();
    let mut names: Vec<String> = Vec::new();
    let mut next = Some(name.to_owned());
    while let Some(name) = next {
        // It becomes a part of a path.
        check_name(&name).map_err(|why| format!("'{name}' is no theme: {why}"))?;
        if names.contains(&name) {
            names.push(name);
            return Err(format!(
                "themes/{}.toml: 'from' leads back to itself: {}",
                names[0],
                names.join(" → ")
            ));
        }
        let file = folder.join(format!("{name}.toml"));
        let text = text_of(&file);
        files.push(file);
        let text = match text {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let shipped = SHIPPED.iter().find(|(shipped, _)| *shipped == name);
                let (_, text) = shipped.ok_or_else(|| {
                    let by = names.last().map(|by| format!(", which '{by}' starts from"));
                    let by = by.unwrap_or_default();
                    format!("There is no theme '{name}'{by}: themes/{name}.toml is not there")
                })?;
                (*text).to_owned()
            }
            Err(e) => return Err(format!("Cannot read themes/{name}.toml: {e}")),
        };
        let written = written(&text).map_err(|why| format!("themes/{name}.toml, {why}"))?;
        let says = |why| format!("themes/{name}.toml, {why}");
        unknown.extend(written.unknown.into_iter().map(says));
        for (role, color) in written.colours {
            all.entry(role).or_insert(color);
        }
        next = written.from;
        names.push(name);
    }
    Ok(all)
}

/// Only of a real file, and not of a large one: a pipe never ends, and the window waits for this.
fn text_of(file: &Path) -> io::Result<String> {
    const MOST: u64 = 64 << 10;
    let about = fs::metadata(file)?;
    if !about.is_file() || about.len() > MOST {
        return Err(io::Error::other("it is no file of colours"));
    }
    let mut text = String::new();
    fs::File::open(file)?.take(MOST).read_to_string(&mut text)?;
    Ok(text)
}

/// The names of all themes, and those files of the person that cannot be one.
pub fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = SHIPPED.map(|(name, _)| name.to_owned()).into();
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    let files = files.map(|file| file.path());
    let mut own: Vec<_> = files
        .filter(|path| path.extension().is_some_and(|end| end == "toml"))
        .filter_map(|path| Some(path.file_stem()?.to_string_lossy().into_owned()))
        .filter(|name| !names.contains(name))
        .collect();
    own.sort();
    names.extend(own);
    names
}

fn written(text: &str) -> Result<Written, String> {
    let line = |at: usize| format!("line {}", 1 + text[..at].matches('\n').count());
    let file = DeTable::parse(text).map_err(|e| {
        let at = e.span().map_or(0, |span| span.start.min(text.len()));
        format!("{}: {}", line(at), e.message())
    })?;
    let mut written = Written::default();
    let mut take = |name: String, value: &Spanned<DeValue>| -> Result<(), String> {
        let line = line(value.span().start);
        let Some((role, _)) = ROLES.iter().find(|(role, _)| *role == name) else {
            let why = format!("{line}: there is no colour '{name}'");
            written.unknown.push(why);
            return Ok(());
        };
        let color = value.get_ref().as_str().and_then(hex);
        let color =
            color.ok_or_else(|| format!("{line}: {name} must be a colour such as \"#1b1f18\""))?;
        written.colours.insert(role, color);
        Ok(())
    };
    let mut from = None;
    for (key, value) in file.get_ref() {
        match (&**key.get_ref(), value.get_ref()) {
            ("from", value) => {
                let name = value.as_str().map(str::to_owned);
                from = Some(name.ok_or_else(|| {
                    format!(
                        "{}: from must be the name of a theme",
                        line(key.span().start)
                    )
                })?);
            }
            (table @ ("mode" | "code" | "terminal"), DeValue::Table(colours)) => {
                for (key, value) in colours {
                    take(format!("{table}.{}", key.get_ref()), value)?;
                }
            }
            (name, _) => take(name.to_owned(), value)?,
        }
    }
    written.from = from;
    Ok(written)
}

fn hex(text: &str) -> Option<Rgb> {
    let digits = text.strip_prefix('#')?;
    let is_hex = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    let [_, r, g, b] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    is_hex.then_some([r, g, b])
}

/// All colours from those that somebody wrote. An error is the one that is missing.
fn made(written: &BTreeMap<&'static str, Rgb>) -> Result<Colours, &'static str> {
    let need = |role| written.get(role).copied().ok_or(role);
    let (surface, ink, active) = (need("surface")?, need("ink")?, need("active")?);
    let is_light = is_light(surface, ink);
    let or = |role, made: Rgb| written.get(role).copied().unwrap_or(made);

    let tint = or("tint", active);
    let selected = or("selected", mix(ink, surface, 0.12));
    // A shadow says little on a dark ground, so what floats is brighter there, also where a file has it darker or
    // hardly brighter.
    let raised = mix(tint, surface, 0.09);
    let floats = match (written.get("floats"), is_light) {
        (Some(own), true) => *own,
        (Some(own), false) if light(*own) >= light(raised) => *own,
        (None, true) => mix([255; 3], surface, 0.6),
        (_, false) => raised,
    };
    // Clearly another ground than that of the content, more by its brightness than by its colour.
    let sidebar = or("sidebar", mix(tint, mix(ink, surface, 0.08), 0.04));
    // One can read it on each ground of the window.
    let clear = |color| readable(color, ink, &[surface, floats, selected], CONTRAST).unwrap_or(ink);
    let in_footer = |color| readable(color, ink, &[surface], CONTRAST).unwrap_or(ink);
    let quiet = or("quiet", clear(mix(ink, surface, 0.6)));

    // The hues are those of Kea's own theme of the same kind.
    let own = self::written(if is_light { LIGHT } else { DARK }).unwrap_or_default();
    let hue = |role| or(role, clear(own.colours.get(role).copied().unwrap_or(ink)));
    let bright = |role, color| or(role, mix(ink, color, 0.25));
    let (red, green) = (hue("terminal.red"), hue("terminal.green"));
    let (yellow, blue) = (hue("terminal.yellow"), hue("terminal.blue"));
    let (magenta, cyan) = (hue("terminal.magenta"), hue("terminal.cyan"));
    // A light theme has a dark "white", because programs write with it on the ground of the terminal.
    let (black, white, bright_white) = match is_light {
        true => (ink, quiet, ink),
        false => (selected, mix(ink, surface, 0.88), mix([255; 3], ink, 0.5)),
    };
    let comment = or("code.comment", quiet);
    let string = or("code.string", green);
    Ok(Colours {
        surface,
        ink,
        active,
        tint,
        selected,
        line: or("line", mix(ink, surface, 0.15)),
        floats,
        sidebar,
        selection: or("selection", mix(active, surface, 0.25)),
        quiet,
        needs_you: or("needs_you", clear(mix(red, yellow, 0.5))),
        done: or("done", green),
        failed: or("failed", red),
        warning: or("warning", yellow),
        info: or("info", blue),
        cursor: or("cursor", ink),
        mode: Mode {
            // It is there most of the time, so it is the quiet one.
            normal: or("mode.normal", quiet),
            insert: or("mode.insert", in_footer(green)),
            visual: or("mode.visual", in_footer(magenta)),
            replace: or("mode.replace", in_footer(red)),
            command: or("mode.command", in_footer(yellow)),
            terminal: or("mode.terminal", in_footer(cyan)),
        },
        code: Code {
            comment,
            variable: or("code.variable", ink),
            keyword: or("code.keyword", yellow),
            function: or("code.function", cyan),
            kind: or("code.kind", string),
            string,
            constant: or("code.constant", magenta),
        },
        terminal: [
            or("terminal.black", black),
            red,
            green,
            yellow,
            blue,
            magenta,
            cyan,
            or("terminal.white", white),
            or("terminal.bright_black", quiet),
            bright("terminal.bright_red", red),
            bright("terminal.bright_green", green),
            bright("terminal.bright_yellow", yellow),
            bright("terminal.bright_blue", blue),
            bright("terminal.bright_magenta", magenta),
            bright("terminal.bright_cyan", cyan),
            or("terminal.bright_white", bright_white),
        ],
    })
}

/// What an editor has behind some text. It is made from the theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behind {
    Selection,
    /// Text that somebody looks for.
    Found,
    /// The bracket that belongs to the one under the cursor.
    Pair,
    /// A word that is the same as the one under the cursor.
    Same,
    Added,
    Removed,
    Changed,
    /// The part of a changed line that is another one.
    Change,
}

const BEHIND: [(Behind, &str); 8] = [
    (Behind::Selection, "the selection"),
    (Behind::Found, "found text"),
    (Behind::Pair, "a pair of brackets"),
    (Behind::Same, "the same word"),
    (Behind::Added, "an added line"),
    (Behind::Removed, "a removed line"),
    (Behind::Changed, "a changed line"),
    (Behind::Change, "the change in a line"),
];

/// How well one can read a text where it stands.
#[derive(Serialize)]
pub struct Seen {
    pub text: &'static str,
    pub on: &'static str,
    pub contrast: f32,
}

/// The least contrast that a text should have, as in WCAG.
pub const CONTRAST: f32 = 4.5;
/// Below this, a person cannot read it.
pub const LEAST: f32 = 3.0;

impl Colours {
    /// The look without a setting.
    pub fn of_kea() -> Colours {
        (written(DARK).ok())
            .and_then(|written| made(&written.colours).ok())
            .expect("a test reads the theme that comes with Kea")
    }

    pub fn is_light(&self) -> bool {
        is_light(self.surface, self.ink)
    }

    /// Make them once for a theme, and keep them.
    pub fn grounds(&self) -> Grounds {
        Grounds::of(self)
    }

    /// Each colour, in the order of [`ROLES`].
    pub fn all(&self) -> impl Iterator<Item = Rgb> {
        let (mode, code) = (&self.mode, &self.code);
        let window = [
            self.surface,
            self.ink,
            self.active,
            self.tint,
            self.selected,
            self.line,
            self.floats,
            self.sidebar,
            self.selection,
            self.quiet,
            self.needs_you,
            self.done,
            self.failed,
            self.warning,
            self.info,
            self.cursor,
            mode.normal,
            mode.insert,
            mode.visual,
            mode.replace,
            mode.command,
            mode.terminal,
            code.comment,
            code.variable,
            code.keyword,
            code.function,
            code.kind,
            code.string,
            code.constant,
        ];
        window.into_iter().chain(self.terminal)
    }

    pub fn behind(&self, what: Behind) -> Rgb {
        let yellow = self.terminal[YELLOW];
        let (color, share) = match what {
            Behind::Selection => return self.selection,
            Behind::Found => (yellow, 0.22),
            Behind::Pair => (self.active, 0.35),
            Behind::Same => (self.ink, 0.12),
            Behind::Added => (self.done, 0.16),
            Behind::Removed => (self.failed, 0.1),
            Behind::Changed => (yellow, 0.12),
            Behind::Change => (yellow, 0.25),
        };
        mix(color, self.surface, share)
    }

    /// For line numbers, and signs that are not in the text.
    pub fn faint(&self) -> Rgb {
        let color = mix(self.quiet, self.surface, 0.7);
        readable(color, self.quiet, &[self.surface], LEAST).unwrap_or(self.quiet)
    }

    /// Each text on each ground where it stands, the worst one first.
    pub fn check(&self) -> Vec<Seen> {
        let all: Vec<_> = (ROLES.iter().map(|(role, _)| *role).zip(self.all())).collect();
        let is_word = |role: &str| {
            let words = ["ink", "quiet", "active", "needs_you", "done", "failed"];
            words.contains(&role)
        };
        let is_code = |role: &str| role.starts_with("code.") || ["warning", "info"].contains(&role);
        let grounds = [
            (self.surface, "surface"),
            (self.floats, "floats"),
            (self.selected, "selected"),
        ];
        let mut seen = Vec::new();
        let mut look = |text, color, on, behind| {
            let contrast = contrast(color, behind);
            seen.push(Seen { text, on, contrast });
        };
        for (role, color) in all {
            for (behind, on) in grounds {
                let stands = match on {
                    "selected" => is_word(role),
                    "floats" => is_word(role) || is_code(role),
                    // Programs have black behind their text.
                    _ => {
                        let is_terminal = role.starts_with("terminal.") && role != "terminal.black";
                        let is_mode = role.starts_with("mode.");
                        is_word(role) || is_code(role) || is_terminal || is_mode
                    }
                };
                if stands {
                    look(role, color, on, behind);
                }
            }
        }
        look("line numbers", self.faint(), "surface", self.surface);
        for (text, color, on, behind) in self.grounds().words() {
            let on = match on {
                "surface" => "a chosen row",
                "the active header" => "the active header",
                "sidebar" => "a row of the sidebar",
                "floats" => "a row of what floats",
                on => on,
            };
            look(text, color, on, behind);
        }
        // An editor makes each colour of code readable there, up to that of the text.
        for (behind, on) in BEHIND {
            look("ink", self.ink, on, self.behind(behind));
        }
        look("surface", self.surface, "cursor", self.cursor);
        look(
            "surface",
            self.surface,
            "the found text you are at",
            self.terminal[YELLOW],
        );
        seen.sort_by(|one, other| one.contrast.total_cmp(&other.contrast));
        seen
    }

    /// As a file, with each colour.
    pub fn file(&self) -> String {
        let mut text = String::new();
        let mut before = "";
        for ((role, says), [r, g, b]) in ROLES.iter().zip(self.all()) {
            let (table, key) = role.split_once('.').unwrap_or(("", role));
            if table != before {
                text += &format!("\n[{table}]\n");
                before = table;
            }
            let line = format!("{key} = \"#{r:02x}{g:02x}{b:02x}\"");
            text += &match says.is_empty() {
                true => format!("{line}\n"),
                false => format!("{line:<27}# {says}\n"),
            };
        }
        text
    }
}

fn is_light(surface: Rgb, ink: Rgb) -> bool {
    light(surface) > light(ink)
}

/// So much of a colour, on another one.
pub fn mix(color: Rgb, on: Rgb, share: f32) -> Rgb {
    std::array::from_fn(|n| {
        (f32::from(color[n]) * share + f32::from(on[n]) * (1.0 - share)).round() as u8
    })
}

/// The colour, or the nearest one on the way to `ink` that has so much contrast on all of these. `None`: there is none.
pub fn readable(color: Rgb, ink: Rgb, on: &[Rgb], least: f32) -> Option<Rgb> {
    let mut steps = (0u8..=10).map(|step| mix(ink, color, f32::from(step) / 10.0));
    steps.find(|color| on.iter().all(|on| contrast(*color, *on) >= least))
}

/// As WCAG has it: from 1, for the same colour, to 21.
pub fn contrast(one: Rgb, other: Rgb) -> f32 {
    let (one, other) = (light(one) + 0.05, light(other) + 0.05);
    one.max(other) / one.min(other)
}

/// How much light it gives, from 0 to 1.
fn light(color: Rgb) -> f32 {
    let [r, g, b] = color.map(|part| {
        let part = f32::from(part) / 255.0;
        match part <= 0.04045 {
            true => part / 12.92,
            false => ((part + 0.055) / 1.055).powf(2.4),
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own with these themes.
    fn folder(name: &str, themes: &[(&str, &str)]) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("kea-themes-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        for (name, text) in themes {
            fs::write(folder.join(format!("{name}.toml")), text).unwrap();
        }
        folder
    }

    fn unreadable(colours: &Colours) -> Vec<String> {
        let seen = colours.check().into_iter();
        let bad = seen.filter(|seen| seen.contrast < LEAST);
        bad.map(|seen| format!("{} on {}: {}", seen.text, seen.on, seen.contrast))
            .collect()
    }

    #[test]
    fn a_person_can_read_the_themes_of_kea() {
        for ((name, _), is_light) in SHIPPED.iter().zip([false, true, false, false, true]) {
            let colours = read(Path::new("/none"), name).colours.unwrap();
            assert_eq!(unreadable(&colours), [""; 0], "{name}");
            assert_eq!(colours.is_light(), is_light, "{name}");
        }
        assert!(Colours::of_kea() == read(Path::new("/none"), "kea-dark").colours.unwrap());
    }

    #[test]
    fn three_colours_make_a_theme_that_one_can_read() {
        for [surface, ink, active] in [
            ["#000000", "#ffffff", "#ff8800"],
            ["#ffffff", "#000000", "#0044aa"],
            ["#1a1b26", "#c0caf5", "#7aa2f7"],
            ["#e6ebec", "#27343a", "#2f6b78"],
            ["#fdf6e3", "#4b5b62", "#1f6fa8"],
        ] {
            let text = format!("surface = '{surface}'\nink = '{ink}'\nactive = '{active}'");
            let colours = made(&written(&text).unwrap().colours).unwrap();
            assert_eq!(unreadable(&colours), [""; 0], "{surface}");
            // What is printed is the same theme.
            let again = made(&written(&colours.file()).unwrap().colours).unwrap();
            assert!(again == colours, "{surface}");
        }
    }

    #[test]
    fn a_theme_starts_from_another_one_and_names_all_its_files() {
        let folder = folder(
            "from",
            &[
                ("mine", "from = 'base'\nink = '#ffffff'"),
                (
                    "base",
                    "from = 'kea-dark'\nink = '#eeeeee'\nquiet = '#aaaaaa'",
                ),
            ],
        );
        let Read { colours, files, .. } = read(&folder, "mine");
        let colours = colours.unwrap();
        assert_eq!((colours.ink, colours.quiet), ([255; 3], [0xaa; 3]));
        assert_eq!(colours.surface, Colours::of_kea().surface);
        let names = ["mine", "base", "kea-dark"].map(|name| folder.join(format!("{name}.toml")));
        assert_eq!(files, names);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_colour_that_kea_does_not_know_is_named_and_changes_nothing() {
        let good = "surface = '#000000'\nink = '#ffffff'\nactive = '#ff8800'\n";
        let with = format!("{good}inc = '#ffffff'\n[code]\nword = 7\n[later]\na = 'b'");
        let folder = folder("later", &[("a", "from = 'b'\nquit = 1"), ("b", &with)]);
        let read = read(&folder, "a");
        assert!(read.colours.unwrap() == made(&written(good).unwrap().colours).unwrap());
        let says = [
            "a.toml, line 2: there is no colour 'quit'",
            "b.toml, line 6: there is no colour 'code.word'",
            "b.toml, line 4: there is no colour 'inc'",
            "b.toml, line 7: there is no colour 'later'",
        ];
        assert_eq!(read.unknown, says.map(|says| format!("themes/{says}")));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_wrong_theme_says_what_is_wrong_and_where() {
        let good = "surface = '#000000'\nink = '#ffffff'\nactive = '#ff8800'\n";
        let with = |more: &str| format!("{good}{more}");
        for (text, says) in [
            (String::new(), "themes/a.toml: it needs 'surface'"),
            (
                "surface = '#000000'\nin".to_owned(),
                "themes/a.toml, line 2: ",
            ),
            (with("quiet = '#fff'"), "line 4: quiet must be a colour"),
            (with("quiet = '#+fffff'"), "line 4: quiet must be a colour"),
            (with("quiet = 7"), "line 4: quiet must be a colour"),
            (with("from = 7"), "line 4: from must be the name"),
            (with("from = 'a'"), "leads back to itself: a → a"),
            (with("from = 'b'"), "leads back to itself: a → b → a"),
            (with("from = 'c'"), "no theme 'c', which 'a' starts from"),
            (with("from = '../a'"), "'../a' is no theme"),
        ] {
            let folder = folder("wrong", &[("a", &text), ("b", "from = 'a'")]);
            let why = read(&folder, "a").colours.unwrap_err();
            assert!(why.contains(says), "{text}: {why}");
            fs::remove_dir_all(folder).unwrap();
        }
        let folder = folder("odd", &[("large", &"#".repeat(1 << 20))]);
        // A device, as a pipe is: it has no end.
        std::os::unix::fs::symlink("/dev/zero", folder.join("zero.toml")).unwrap();
        for name in ["large", "zero"] {
            let why = read(&folder, name).colours.unwrap_err();
            assert!(why.contains("it is no file of colours"), "{why}");
        }
        fs::remove_dir_all(folder).unwrap();
        for name in ["../a", "/etc/a", "", ".", "a/b", "-a"] {
            let Read { colours, files, .. } = read(Path::new("/none"), name);
            assert!(colours.is_err() && files.is_empty(), "{name}");
        }
    }
}
