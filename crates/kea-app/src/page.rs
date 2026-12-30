//! The settings as a tab of this window alone. No server hears of it: the settings are those of the machine that the
//! person sits at. Its rows come from the list that `kea settings list` has ([`look::ALL`]), so a new setting shows
//! here by itself. Only a last choice does not: it is made in its box. The card beside them has a real editor and a real terminal, with a text that never changes.

use std::time::Duration;

use kea_client::look::{self, OFF, Setting, Takes, word};
use kea_client::{Settings, theme};
use kea_nvim::Value;
use kea_nvim::screen::Screen;
use kea_term::Rgb;
use rune::text::installed_families;
use rune::{Cursor, El, Icon, Phase, ScrollSpec, Tx, col, el, icon, row, spacer, text};

use crate::agent::{DOT, PLUS};
use crate::button::{Is, Rank, button};
use crate::command::Action;
use crate::draw::rgb;
use crate::editor::{Editor, stream};
use crate::folders::PickedFor;
use crate::ground;
use crate::layout::{self, EDGE, INNER, INSET, LINE, OVER, ROOM, Rect, STEP, TITLE, round};
use crate::machine::HERE;
use crate::order::Did;
use crate::pane::Pane;
use crate::panel::{Choice, step};
use crate::shortcuts::InList;
use crate::sidebar;
use crate::terminal::{Shows, Terminal};
use crate::theme::Theme;
use crate::window::{Which, Window, bar, cell, cross};

pub const NAME: &str = "Settings";

/// In the style of the other signs.
pub static SIGN: Icon = Icon::svg(
    "settings",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.5 4.5H9M13 4.5h1.5M1.5 11.5H3M7 11.5h7.5M9 2.5h4v4H9zM3 9.5h4v4H3z"/></svg>"#,
);
static MINUS: Icon = Icon::svg(
    "minus",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M2.5 8h11"/></svg>"#,
);

/// A held button waits so long before its second step, and then between two.
const WAITS: Duration = Duration::from_millis(400);
const AGAIN: Duration = Duration::from_millis(60);

/// The cards begin at the side, where the sign in the header and the names of their groups do.
const PAD: f32 = INNER;
const ROW: f32 = 36.0;
/// With a line of quiet text under the name.
const HIGH_ROW: f32 = 52.0;
/// From the edge of a row to its words.
const INSIDE: f32 = EDGE;
/// The lines at the top and at the end, about the files.
const FILE: f32 = 44.0;
const CONTROL: f32 = layout::BUTTON;
/// The name of a font or a theme gets cut at this width.
const LONGEST: f32 = 168.0;
/// The rows get tight below the first one, and the way from a name to its control gets long above the second.
const ROWS: (f32, f32) = (400.0, 560.0);
const CARD: (f32, f32) = (210.0, 480.0);
/// So many rows has the editor of the card, and so many the terminal.
const LINES: (f32, f32) = (9.0, 7.0);

pub struct Page {
    /// The row that has the keys, in [`shown`].
    at: usize,
    /// A key or a button is down and changes a setting. When it is up, the file changes once.
    pub held: Option<Held>,
    /// Why the last change is not in the file.
    pub failed: Option<String>,
    editor: Editor,
    /// Without memory for it, there is none.
    terminal: Option<Terminal>,
}

/// The window has the new value already, and the file not yet.
pub struct Held {
    setting: &'static Setting,
    /// What the file has.
    pub before: String,
}

impl Page {
    pub fn new(theme: &Theme) -> Page {
        let (pane, _) = stream::halves();
        pane.shown().show(&code(), true);
        let terminal = Pane::new(theme.terminal()).ok().map(|(pane, _)| {
            let terminal = Terminal::new(pane);
            terminal.writes(SAID);
            terminal
        });
        let mut page = Page {
            at: 0,
            held: None,
            failed: None,
            editor: Editor::new(pane),
            terminal,
        };
        page.renew(theme);
        page
    }

    /// The look is another one.
    pub fn renew(&mut self, theme: &Theme) {
        self.editor.renew();
        self.editor.take(theme, 0.0);
        if let Some(terminal) = &mut self.terminal {
            terminal.renew(theme);
            terminal.take();
        }
    }

    fn setting(&self) -> &'static Setting {
        &shown()[self.at]
    }
}

/// The settings that have a row: those before the first last choice.
fn shown() -> &'static [Setting] {
    let count = (look::ALL.iter()).take_while(|setting| !matches!(setting.takes, Takes::Last(_)));
    &look::ALL[..count.count()]
}

/// The value one step further, as it is written. `None`: this setting has no steps.
fn stepped(setting: &Setting, now: &str, by: isize) -> Option<String> {
    match &setting.takes {
        Takes::PercentOrOff(_, most, _) if now == OFF => match by > 0 {
            true => Some(OFF.to_owned()),
            false => Some(most.to_string()),
        },
        Takes::PercentOrOff(_, most, _) if by > 0 && now == most.to_string() => {
            Some(OFF.to_owned())
        }
        Takes::Number(least, most, step) | Takes::PercentOrOff(least, most, step) => {
            // To the next whole step, also from a number between two.
            let now = now.parse::<f64>().ok()?;
            let next = match by > 0 {
                true => (now / step + 1e-6).floor() + 1.0,
                false => (now / step - 1e-6).ceil() - 1.0,
            };
            let next = (next * step * 1000.0).round() / 1000.0;
            // Not past the default: it can be between two steps, and the keys must find it again.
            let usual = usual(setting).parse::<f64>().ok()?;
            let is_between = now.min(next) < usual && usual < now.max(next);
            let next = if is_between { usual } else { next };
            Some(next.clamp(*least, *most).to_string())
        }
        Takes::One(words) => {
            let at = words.iter().position(|word| *word == now)?;
            let next = at.saturating_add_signed(by).min(words.len() - 1);
            Some(words[next].to_owned())
        }
        Takes::Switch => Some((by > 0).to_string()),
        Takes::Fonts | Takes::Theme | Takes::Folder | Takes::Last(_) => None,
    }
}

/// The default, as it is written.
pub fn usual(setting: &Setting) -> String {
    word(&setting.of(&Settings::default()))
}

/// Those of the system, and the two in Kea. With it: whether all its characters have one width.
fn every_font() -> impl Iterator<Item = (&'static str, bool)> {
    let installed = installed_families().iter();
    let installed = installed.map(|font| (font.name(), font.monospace()));
    installed.chain([("JetBrains Mono", true), ("Instrument Sans", false)])
}

/// Each one once, by its name.
pub fn fonts() -> Vec<(&'static str, bool)> {
    let mut all: Vec<_> = every_font().collect();
    all.sort_by_cached_key(|(name, _)| name.to_lowercase());
    all.dedup_by_key(|(name, _)| *name);
    all
}

/// Whether one of these names, with commas between them, is that of a font here.
fn is_installed(names: &str) -> bool {
    let mut names = names
        .split(',')
        .map(|name| name.trim().trim_matches(['"', '\'']));
    names.any(|name| every_font().any(|(font, _)| font.eq_ignore_ascii_case(name)))
}

/// A word of the file, for a person.
pub fn said(word: &str) -> String {
    let mut letters = word.chars();
    let first = letters.next().map(|first| first.to_uppercase());
    first.into_iter().flatten().chain(letters).collect()
}

/// A click opens the settings file at the line that a message names.
fn line_of(why: &str) -> Option<u64> {
    let (_, after) = why.split_once("line ")?;
    after.split(':').next()?.parse().ok()
}

impl Window {
    /// Shows the page, and leaves out nothing of what the tab before has.
    pub fn open_page(&mut self, tx: &mut Tx) {
        if self.page.is_none() {
            self.page = Some(Page::new(self.theme()));
        }
        self.show_page(Which::Settings, tx.clock());
    }

    /// Changes it in the window, and not yet in the file. A file with a fault in it gets no change.
    fn try_setting(&mut self, setting: &'static Setting, new: &str) {
        let now = word(&setting.of(&self.settings.now));
        if new == now || self.settings.fault().is_some() {
            return;
        }
        // Only one waits for the file.
        if self
            .held_setting()
            .is_some_and(|(held, _)| held.name != setting.name)
        {
            self.save_setting();
        }
        let had_sidebar = self.settings.now.sidebar.show;
        let changed = self.settings.now.change(setting, new);
        let Some(page) = &mut self.page else { return };
        page.failed = changed.err();
        if page.failed.is_none() {
            page.held.get_or_insert(Held {
                setting,
                before: now,
            });
        }
        self.looks_new(had_sidebar);
    }

    /// Writes what the window has already. When that fails, the window goes back to what the file has.
    pub fn save_setting(&mut self) {
        let Some((setting, new)) = self.held_setting() else {
            return;
        };
        let held = self.page.as_mut().and_then(|page| page.held.take());
        // The same: one went there and back.
        let Some(Held { before, .. }) = held.filter(|held| held.before != new) else {
            return;
        };
        if let Err(why) = self.write_setting(setting, &new) {
            self.fail_setting(why);
            let had_sidebar = self.settings.now.sidebar.show;
            let _ = self.settings.now.change(setting, &before);
            self.looks_new(had_sidebar);
        }
    }

    /// The page says why a change is not in the file. Without the folder: there is one line for all of it.
    pub fn fail_setting(&mut self, why: String) {
        if let Some(page) = &mut self.page {
            let path = self.paths.settings.display().to_string();
            page.failed = Some(why.replace(&path, "settings.toml"));
        }
    }

    /// What the window has and the file not yet. A file that comes now must not take it back.
    pub fn held_setting(&self) -> Option<(&'static Setting, String)> {
        let setting = self.page.as_ref()?.held.as_ref()?.setting;
        Some((setting, word(&setting.of(&self.settings.now))))
    }

    /// A change that is whole at once, such as a choice in a list.
    pub fn set_setting(&mut self, setting: &'static Setting, new: &str) {
        if let Takes::Theme = setting.takes {
            let folder = self.changes.profile.themes().unwrap_or_default();
            if let Ok(colours) = theme::read(&folder, new).colours {
                self.set_theme(new.to_owned(), colours);
            }
            return;
        }
        self.try_setting(setting, new);
        self.save_setting();
    }

    /// Gives the keys to this row.
    fn go_to_row(&mut self, at: usize) {
        if let Some(page) = &mut self.page {
            page.at = at;
        }
    }

    /// One step of the row with the keys.
    fn turn(&mut self, by: isize) {
        let Some(setting) = self.page.as_ref().map(Page::setting) else {
            return;
        };
        let now = word(&setting.of(&self.settings.now));
        if let Some(new) = stepped(setting, &now, by) {
            self.try_setting(setting, &new);
        }
    }

    /// Enter on the row with the keys: what a click on its control does.
    fn take_row(&mut self, tx: &mut Tx) {
        let Some(setting) = self.page.as_ref().map(Page::setting) else {
            return;
        };
        let now = word(&setting.of(&self.settings.now));
        match setting.takes {
            Takes::Number(..) | Takes::PercentOrOff(..) | Takes::Last(_) => {}
            Takes::Switch => self.turn(if now == "true" { -1 } else { 1 }),
            // After the last word comes the first.
            Takes::One(words) => match words.last() == Some(&&now[..]) {
                true => self.try_setting(setting, words[0]),
                false => self.turn(1),
            },
            Takes::Fonts => self.find_font(setting, tx),
            Takes::Theme => self.find_theme(tx),
            // The setting is of this machine.
            Takes::Folder => self.find_folder(HERE, PickedFor::Setting(setting), tx),
        }
    }

    /// A key while the page shows. `does`: what it does in a list.
    pub fn page_hears(&mut self, did: &Did, does: Option<InList>, tx: &mut Tx) {
        let is_held = tx.key_repeat();
        let Some(page) = &self.page else { return };
        if let Some(by) = does.and_then(InList::steps) {
            let at = step(page.at, by, shown().len() - 1);
            self.go_to_row(at);
            return tx.scroll_into_view(key_of(&shown()[at]));
        }
        match (did, does) {
            (_, Some(InList::Close)) if !is_held => self.close_page(tx),
            (_, Some(InList::Take | InList::TakeBeside)) if !is_held => self.take_row(tx),
            (Did::Key(key), None) => match &key.to_string()[..] {
                "left" => self.turn(-1),
                "right" => self.turn(1),
                _ => {}
            },
            _ => {}
        }
    }

    /// Why the last change is not in the file, or what is wrong with that.
    fn wrong_setting<'a>(&'a self, page: &'a Page) -> Option<&'a str> {
        self.settings.fault().or(page.failed.as_deref())
    }

    /// Opens the settings file, at the line with the fault.
    fn open_file(&mut self, tx: &mut Tx) {
        let why = self.page.as_ref().and_then(|page| self.wrong_setting(page));
        let line = why.and_then(line_of);
        self.edit_own(self.paths.settings.clone(), line, tx);
    }

    /// `at`: its place. `buttons`: as for [`bar`].
    pub fn page_view(&self, page: &Page, at: Rect, buttons: (f32, f32), shows: &Shows) -> El {
        let theme = &shows.theme.on(&shows.theme.grounds.page);
        let close = cross(format!("Close {NAME}"), true, theme);
        let close = close.on_press(|s: &mut Window, tx: &mut Tx| s.close_page(tx));
        let title = text(NAME).font(theme.medium).color(rgb(theme.ink));
        // What is wrong with the settings, the page says itself.
        let wrong = self.wrong(at.w / 2.0);
        let wrong = wrong.filter(|_| self.settings.fault().is_none());
        let bar = bar(buttons)
            .window_drag()
            .child(sidebar::sign_of_page(&SIGN, theme.ink))
            .child(title.ml(STEP - OVER))
            .children(wrong)
            .child(spacer())
            .child(close);
        let (rows, card) = widths(at.w);
        let height = at.h - TITLE;
        let (list, needs) = self.rows(page, rows, theme);
        let list = list.w(rows + 2.0 * PAD).h_full().px(PAD);
        // With an area that scrolls, Rune draws the whole window again for each key.
        let list = match needs > height {
            true => list.scroll(ScrollSpec::default()),
            false => list,
        };
        let card = card.map(|width| {
            let card = page.card(width.floor(), height - 2.0 * PAD, shows);
            card.absolute(rows + 2.0 * PAD, PAD)
        });
        let body = el().w_full().h(height).clip_corners([0.0; 4]);
        let page = col().w_full().h_full().label(NAME).child(bar);
        page.child(body.child(list.key("settings")).children(card))
    }

    /// All rows with their groups, and how high that is.
    fn rows(&self, page: &Page, width: f32, theme: &Theme) -> (El, f32) {
        let mut needs = 2.0 * FILE;
        let mut groups = Vec::new();
        let all: Vec<_> = shown().iter().enumerate().collect();
        for group in all.chunk_by(|(_, a), (_, b)| a.group == b.group) {
            let name = text(format!("{:?}", group[0].1.group));
            let name = name.font(theme.group).color(rgb(theme.ink));
            let name = row().h(ROW).mt(5.0).items_center().child(name);
            let rows = group.iter().map(|(at, setting)| {
                let (row, height) = self.row(page, *at, setting, theme);
                needs += height;
                row
            });
            let rows = col()
                .w_full()
                .py(INSET - LINE)
                .radius(round::CARD)
                .children(rows);
            let rows = rows.fill(ground::card(theme));
            needs += ROW + 5.0 + 2.0 * (INSET - LINE) + 9.0;
            groups.push(col().w(width).mb(9.0).child(name).child(rows));
        }
        let (says, is_wrong) = match self.wrong_setting(page) {
            Some(why) => (why.to_owned(), true),
            None => ("Each change is saved in settings.toml".to_owned(), false),
        };
        let top = file("settings-file", says, is_wrong, theme);
        let end = file(
            "keys-file",
            "The keys are in keys.toml".to_owned(),
            false,
            theme,
        );
        // Nothing can change before the file is right.
        let dim = if self.settings.fault().is_some() {
            0.5
        } else {
            1.0
        };
        let groups = col().children(groups).opacity(dim);
        let list = col()
            .child(top.on_press(|s: &mut Window, tx: &mut Tx| s.open_file(tx)))
            .child(groups)
            .child(end.on_press(|s: &mut Window, tx: &mut Tx| {
                s.does(Did::Chose(Choice::Act(Action::Keys)), tx)
            }));
        (list, needs)
    }

    fn row(&self, page: &Page, at: usize, setting: &'static Setting, theme: &Theme) -> (El, f32) {
        let now = word(&setting.of(&self.settings.now));
        let is_missing = matches!(setting.takes, Takes::Fonts) && !is_installed(&now);
        let under = match is_missing {
            true => Some("Not installed here"),
            false => setting.from,
        };
        let height = if under.is_some() { HIGH_ROW } else { ROW };
        let is_at = page.at == at;
        let line = row()
            .key(key_of(setting))
            .role("group")
            .label(format!("{}, {}", setting.title, said(&now)))
            .w_full()
            .h(height)
            .px(INSIDE)
            .gap(INSIDE)
            .items_center()
            .on_background_press(move |s: &mut Window, _: &mut Tx| s.go_to_row(at));
        // Its ground lies in the card, with as much around it as above its first row.
        let line = ground::line(line, is_at, theme);
        let title = text(setting.title).font(theme.font).color(rgb(theme.ink));
        let quiet = |says: String| text(says).font(theme.font).color(rgb(theme.quiet));
        let name = col()
            .help(setting.says)
            .child(title.nowrap())
            .children(under.map(|under| quiet(under.to_owned()).nowrap()));
        let usual = usual(setting);
        let reset = (now != usual).then(|| {
            let says = match (&setting.takes, &usual[..]) {
                (Takes::Switch, "true") => "on",
                (Takes::Switch, _) => "off",
                (_, usual) => usual,
            };
            button("Reset", Rank::Other, Is::Ready, theme)
                .key("reset")
                .label(format!("Reset to {says}"))
                .help(format!("To {says}"))
                .on_press(move |s: &mut Window, _: &mut Tx| {
                    s.go_to_row(at);
                    s.set_setting(setting, &usual);
                })
        });
        let line = line
            .child(name)
            .child(spacer())
            .children(reset)
            .child(control(at, setting, &now, theme));
        (line, height)
    }
}

/// Of the rows and the card. The rows get most of it, and without enough for both, there is no card.
pub fn widths(all: f32) -> (f32, Option<f32>) {
    let room = all - 2.0 * PAD;
    let beside = room - PAD;
    let rows = (beside * 0.58).clamp(ROWS.0, ROWS.1);
    match beside - rows {
        card if card >= CARD.0 => (rows, Some(card.min(CARD.1))),
        _ => (room.min(ROWS.1), None),
    }
}

fn key_of(setting: &Setting) -> String {
    format!("setting-{}", setting.name)
}

/// A line about a file, and a click opens it.
fn file(key: &'static str, says: String, is_wrong: bool, theme: &Theme) -> El {
    let dot = is_wrong.then(|| {
        let dot = el().size(DOT, DOT).radius(DOT / 2.0);
        dot.fill(rgb(theme.failed))
    });
    let color = if is_wrong { theme.ink } else { theme.quiet };
    let line = text(says.clone()).font(theme.font).color(rgb(color));
    let line = line.group_color(rgb(theme.ink)).min_w(0.0).truncate();
    row()
        .key(key)
        .label(says.clone())
        .help(if is_wrong {
            says
        } else {
            "Opens the file".to_owned()
        })
        .h(FILE)
        .gap(8.0)
        .items_center()
        .hover_group()
        .cursor(Cursor::Pointer)
        .focusable(false)
        .children(dot)
        .child(line)
}

/// Values beside each other, each with its words, and one of them is chosen. `edge`: of the frame.
pub fn one_of<T: PartialEq + Copy + 'static>(
    values: impl IntoIterator<Item = (T, String)>,
    now: T,
    edge: Rgb,
    theme: &Theme,
    take: impl Fn(&mut Window, T, &mut Tx) + Copy + 'static,
) -> El {
    let parts = values.into_iter().enumerate().map(|(nth, (value, word))| {
        let is_chosen = value == now;
        let color = if is_chosen { theme.ink } else { theme.quiet };
        let says = text(word.clone()).font(theme.font).color(rgb(color));
        let part = part(theme)
            .key(word.clone())
            .label(word)
            .role("radio")
            .px(10.0)
            .hover_group()
            .child(says.group_color(rgb(theme.ink)).min_w(0.0).truncate())
            .on_press(move |s: &mut Window, tx: &mut Tx| take(s, value, tx));
        let part = match is_chosen {
            true => part.fill(ground::pressed(theme)),
            false => part,
        };
        // Where the frame gives way in a narrow place, only the first words get cut.
        match nth {
            0 => part.min_w(0.0).shrink(),
            _ => part,
        }
    });
    frame(edge, theme).children(parts)
}

/// The height of a switch, and of the knob in it.
const TRACK: f32 = 20.0;
const KNOB: f32 = 14.0;

/// Around a control. It has a ground of its own, so that what is chosen in it shows on a band too.
fn frame(edge: Rgb, theme: &Theme) -> El {
    let line = match edge == theme.line {
        true => rune::Color::TRANSPARENT,
        false => rgb(edge),
    };
    row()
        .h(CONTROL)
        .padding(2.0)
        .radius(round::CONTROL)
        .fill(ground::control(theme))
        .border(LINE, line)
}

fn part(theme: &Theme) -> El {
    row()
        .h_full()
        .center()
        .focusable(false)
        .radius(round::PART)
        .hover_fill(ground::hover(theme))
}

/// What stands at the right end of a row.
fn control(at: usize, setting: &'static Setting, now: &str, theme: &Theme) -> El {
    let frame = frame(theme.line, theme);
    let part = || part(theme);
    let font = theme.font.features("'tnum' 1");
    match &setting.takes {
        Takes::Number(..) | Takes::PercentOrOff(..) => {
            let button = |sign: &'static Icon, by: isize, says: &str| {
                let is_last = stepped(setting, now, by).as_deref() == Some(now);
                let color = if is_last { theme.line } else { theme.ink };
                part()
                    .key(says)
                    .role("button")
                    .label(format!("{}, {says}", setting.title))
                    .w(CONTROL)
                    .child(icon(sign, layout::icon::TINY).color(rgb(color)))
                    .on_drag(move |s: &mut Window, drag, tx| match drag.phase {
                        Phase::Down => {
                            s.go_to_row(at);
                            s.turn(by);
                            tx.drag_repeat_after(WAITS);
                        }
                        Phase::Move if tx.drag_repeat() => {
                            s.turn(by);
                            tx.drag_repeat_after(AGAIN);
                        }
                        Phase::Move => {}
                        Phase::Up => s.save_setting(),
                    })
            };
            let is_percent = matches!(setting.takes, Takes::PercentOrOff(..)) && now != OFF;
            let unit = if is_percent { "%" } else { "" };
            let number = text(format!("{now}{unit}"))
                .font(font)
                .color(rgb(theme.ink));
            let number = row().w(56.0).h_full().center().child(number);
            frame
                .child(button(&MINUS, -1, "less"))
                .child(number)
                .child(button(&PLUS, 1, "more"))
        }
        Takes::One(words) => {
            let values = words.iter().map(|word| (Some(*word), said(word)));
            let now = words.iter().copied().find(|word| *word == now);
            one_of(values, now, theme.line, theme, move |s, word, _| {
                s.go_to_row(at);
                s.set_setting(setting, word.unwrap_or_default());
            })
        }
        Takes::Switch => {
            let is_on = now == "true";
            let knob = el().size(KNOB, KNOB).radius(KNOB / 2.0);
            let (track, knob) = match is_on {
                true => (theme.active, knob.fill(rgb(theme.surface))),
                false => (theme.surface, knob.fill(rgb(theme.quiet))),
            };
            let edge = if is_on { theme.active } else { theme.quiet };
            let track = row()
                .radius(TRACK / 2.0)
                .size(36.0, TRACK)
                .px(2.0)
                .items_center()
                .fill(rgb(track))
                .border(LINE, rgb(edge));
            let track = if is_on { track.child(spacer()) } else { track };
            el().key("switch")
                .role("switch")
                .label(setting.title)
                .h(CONTROL)
                .center()
                .focusable(false)
                .on_press(move |s: &mut Window| {
                    s.go_to_row(at);
                    s.set_setting(setting, &(!is_on).to_string());
                })
                .child(track.child(knob))
        }
        // It has no row.
        Takes::Last(_) => el(),
        Takes::Fonts | Takes::Theme | Takes::Folder => {
            let name = text(now.to_owned()).font(theme.font).color(rgb(theme.ink));
            let list = part()
                .key("list")
                .label(format!("{}, choose another one", setting.title))
                .pl(10.0)
                .pr(6.0)
                .gap(6.0)
                .max_w(LONGEST)
                .child(name.min_w(0.0).truncate())
                .child(icon(&sidebar::OPEN, layout::icon::SMALL).color(rgb(theme.quiet)))
                .on_press(move |s: &mut Window, tx: &mut Tx| {
                    s.go_to_row(at);
                    s.take_row(tx);
                });
            frame.child(list)
        }
    }
}

impl Page {
    /// The editor above the terminal. In a low window, each has fewer rows, and none is cut in half.
    fn card(&self, width: f32, room: f32, shows: &Shows) -> El {
        let theme = shows.theme;
        let editor = Shows {
            cell: cell(theme.text),
            composed: "",
            ..*shows
        };
        let terminal = Shows {
            has_keys: false,
            composed: "",
            ..*shows
        };
        let [above, _, below, _] = ROOM;
        let part = |rows: f32, cell: (f32, f32), view: Option<El>| {
            let fit = (room * rows / (LINES.0 + LINES.1) - above - below) / cell.1;
            let height = above + fit.floor().clamp(1.0, rows) * cell.1;
            let rows = el()
                .w_full()
                .h(height)
                .clip_corners([0.0; 4])
                .children(view);
            // A card has its words further in than its edge. A pane has not.
            col().w_full().px(EDGE).pb(below).a11y_hidden().child(rows)
        };
        let view = self.editor.view(&editor).0;
        let above = part(LINES.0, editor.cell, Some(view));
        let view = self.terminal.as_ref().map(|t| t.view(&terminal));
        let below = part(LINES.1, terminal.cell, view);
        col()
            .key("card")
            .w(width)
            // Else the band of a line would cover the frame.
            .padding(LINE)
            .radius(round::CARD)
            .border(crate::layout::HAIR, ground::hair(theme))
            .child(above)
            .child(ground::across(theme))
            .child(below)
    }
}

/// What a terminal of the card shows. Like the code, it is made up.
const SAID: &str = "\x1b[32m~/shop\x1b[0m $ cargo test\r\n\
    \x1b[32m   Compiling\x1b[0m shop\r\n\
    running 3 tests\r\n\
    price \x1b[32mok\x1b[0m\r\n\
    stock \x1b[32mok\x1b[0m\r\n\
    order \x1b[31mfailed\x1b[0m\r\n\
    \x1b[32m~/shop\x1b[0m $ ";

/// A few lines of code, as Neovim would send them. The cursor is in the fourth one.
fn code() -> Screen {
    // The groups of Neovim, by the letters below.
    const GROUPS: [(char, &str); 10] = [
        (' ', "Normal"),
        ('l', "LineNr"),
        ('L', "CursorLineNr"),
        ('_', "CursorLine"),
        ('c', "@comment"),
        ('k', "@keyword"),
        ('f', "@function"),
        ('t', "@type"),
        ('s', "@string"),
        ('n', "@number"),
    ];
    const LINES: [(&str, &str); 9] = [
        ("// With the tax.", "cccccccccccccccc"),
        ("fn price(sum: u32) {", "kk fffff      ttt"),
        ("    let tax = 19;", "    kkk       nn"),
        ("    if sum == 0 {", "    kk        n"),
        ("        return \"free\";", "        kkkkkk ssssss"),
        ("    }", ""),
        ("    show(sum + tax)", "    ffff"),
        ("}", ""),
        ("", ""),
    ];
    const THIS: usize = 3;
    let event = |name: &str, args: Vec<Value>| Value::Array(vec![name.into(), args.into()]);
    let id = |letter: char| GROUPS.iter().position(|of| of.0 == letter).unwrap_or(0) as u64;
    let mut events = vec![
        event("grid_resize", vec![1.into(), 80.into(), 9.into()]),
        event("grid_resize", vec![2.into(), 80.into(), 9.into()]),
        event("win_pos", vec![2.into(), 7.into()]),
        event(
            "win_viewport",
            [2, 7, 0, 9, THIS as u64, 7, 8, 0].map(Value::from).to_vec(),
        ),
        event("kea_pane", vec![2.into(), true.into(), false.into()]),
    ];
    // One look has the band of the line below its colour.
    for (at, (_, group)) in GROUPS.iter().enumerate() {
        for band in [0, 100] {
            let item = |name: &str| {
                let item = [("kind", "ui"), ("ui_name", name), ("hi_name", name)];
                Value::Map(item.map(|(key, value)| (key.into(), value.into())).to_vec())
            };
            let below = (band > 0).then(|| item("CursorLine"));
            let items = below.into_iter().chain([item(group)]).collect();
            let none = Value::Map(Vec::new());
            let id = (at as u64 + band).into();
            let look = vec![id, none.clone(), none, Value::Array(items)];
            events.push(event("hl_attr_define", look));
        }
    }
    for (at, (words, letters)) in LINES.iter().enumerate() {
        let (number, band, rest) = match at == THIS {
            true => ('L', 100, id('_')),
            false => ('l', 0, 0),
        };
        let cell = |text: String, id: u64, count: usize| {
            Value::Array(vec![text.into(), id.into(), (count as u64).into()])
        };
        let before = format!(" {} ", at + 1);
        let before = before.chars().map(|c| (c, id(number)));
        let letters = letters.chars().chain(std::iter::repeat(' '));
        let words = words.chars().zip(letters.map(|letter| id(letter) + band));
        let mut cells: Vec<_> = (before.chain(words))
            .map(|(c, id)| cell(c.to_string(), id, 1))
            .collect();
        cells.push(cell(" ".to_owned(), rest, 80 - cells.len()));
        let (at, cells) = ((at as u64).into(), cells.into());
        let row = vec![2.into(), at, 0.into(), cells, false.into()];
        events.push(event("grid_line", row));
    }
    let cursor = [2, THIS as u64, 7].map(Value::from).to_vec();
    events.push(event("grid_cursor_goto", cursor));
    let mut screen = Screen::default();
    screen.redraw(&events);
    screen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_goes_to_the_next_whole_one_and_ends_at_the_ends() {
        let step =
            |name: &str, now: &str, by| stepped(Setting::named(name).unwrap(), now, by).unwrap();
        for (name, now, less, more) in [
            ("font.size", "14", "13", "15"),
            ("font.size", "72", "71", "72"),
            ("font.size", "6.5", "6", "7"),
            ("line_height", "1.618", "1.6", "1.65"),
            // The default is between two steps, and a person with keys alone finds it again.
            ("line_height", "1.6", "1.55", "1.618"),
            ("line_height", "1.65", "1.618", "1.7"),
            ("line_height", "1.15", "1.1", "1.2"),
            ("scroll.sensitivity", "0.3", "0.2", "0.4"),
            ("orchestrator.refresh_at", "60", "55", "65"),
            ("orchestrator.refresh_at", "5", "5", "10"),
            ("orchestrator.refresh_at", "95", "90", "off"),
            ("orchestrator.refresh_at", "off", "95", "off"),
            ("cursor.style", "solid", "solid", "outline"),
            ("cursor.blink", "true", "false", "true"),
        ] {
            assert_eq!(step(name, now, -1), less, "{name} {now}");
            assert_eq!(step(name, now, 1), more, "{name} {now}");
        }
    }

    #[test]
    fn a_message_about_the_file_has_the_line_to_open() {
        assert_eq!(
            line_of("settings.toml, line 12: font.size must be a number"),
            Some(12)
        );
        assert_eq!(
            line_of("cannot write /me/settings.toml: it is a link"),
            None
        );
    }
}
