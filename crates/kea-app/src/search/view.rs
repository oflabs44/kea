//! How the panel shows a [`Search`]: the rows, and beside them the file of the chosen one when the window has the room.

use std::ffi::OsString;

use rune::text::{advance, measure};
use rune::{El, GrowthSpec, ScrollSpec, Span, TextStyle, Tx, col, el, icon, rich, row, text};

use kea_client::{PickRow, PickSource, Text};
use kea_term::Rgb;

use super::colours::Painted;
use super::{At, Far, Preview, Search, Slow};
use crate::draw::rgb;
use crate::editor::gutter;
use crate::editor::look::{Look, Mark};
use crate::files::{File, sign};
use crate::kinds;
use crate::layout::{self, LINE};
use crate::panel::{ABOVE, Choice, FIELD, LINE_HEIGHT, MOST, PAD, Reply, WIDTH, one_of};
use crate::theme::Theme;
use crate::window::Window;

/// With a preview, the card is so wide at most, and its list has this part of it.
const WIDE: f32 = 1080.0;
const LIST: f32 = 0.44;
/// A window with less room than this has no preview.
const LEAST: f32 = 880.0;
/// So many rows beside a preview. They have their place from the start, so nothing moves as one types.
const TALL: usize = 14;
/// And above a preview.
const FEW: usize = 4;
/// Between a sign and the words after it.
const GAP: f32 = 10.0;
const SIGN: f32 = 20.0;

/// What the list and the preview get of the card.
pub struct Place {
    pub width: f32,
    list: f32,
    preview: Stands,
}

/// Where the preview is.
#[derive(Clone, Copy, PartialEq)]
enum Stands {
    Nowhere,
    /// So wide.
    Beside(f32),
    /// Below the list, where the window has no room beside it. A file has none then, but a text of a question can be a
    /// message that goes out.
    Below,
}

pub fn has_preview((w, _): (f32, f32)) -> bool {
    w >= LEAST
}

impl Place {
    /// `shows`: some row has something to show beside the list. `is_text`: of a question, and no file.
    fn of(size: (f32, f32), shows: bool, is_text: bool) -> Place {
        if !shows || !has_preview(size) {
            let width = WIDTH.min(size.0 - 2.0 * PAD).floor();
            return Place {
                width,
                list: width,
                preview: match shows && is_text {
                    true => Stands::Below,
                    false => Stands::Nowhere,
                },
            };
        }
        let width = WIDE.min(size.0 - 80.0).floor();
        let list = (width * LIST).floor();
        Place {
            width,
            list,
            preview: Stands::Beside(width - list),
        }
    }
}

impl Search {
    /// How many there are, for the end of the field.
    pub fn count(&self) -> String {
        if self.question().is_some() {
            // To leave it is no answer, and only this says which one is which.
            let is_over = matches!(self.far, Far::Failed(_));
            return if is_over { "" } else { "Esc says no" }.to_owned();
        }
        let is_unasked = self.of.as_ref().is_none_or(|text| {
            matches!(self.source, PickSource::Text | PickSource::Symbols) && text.trim().is_empty()
        });
        if is_unasked || matches!(self.far, Far::Failed(_)) {
            return String::new();
        }
        let mut says = String::new();
        let digits = self.total.to_string();
        for (at, digit) in digits.chars().enumerate() {
            if at > 0 && (digits.len() - at).is_multiple_of(3) {
                says.push(',');
            }
            says.push(digit);
        }
        match self.far {
            Far::Cut => says.push('+'),
            Far::Waits | Far::Runs => says.push('…'),
            Far::Done | Far::Failed(_) | Far::Lost => {}
        }
        says
    }

    /// For the person, when there is more to say than the rows do.
    fn says(&self) -> Option<String> {
        let is_empty = self.total == 0;
        Some(match &self.far {
            Far::Failed(why) => why.clone(),
            Far::Lost if self.question().is_some() => {
                "Not connected. You can answer when the connection is back.".to_owned()
            }
            Far::Lost => {
                "Not connected. The search goes on when the connection is back.".to_owned()
            }
            Far::Waits | Far::Runs if self.slow != Slow::No => {
                let whose = self.elsewhere.as_ref();
                match self.slow {
                    Slow::Line => match whose {
                        Some(machine) => format!("{machine} does not answer yet."),
                        None => "Kea does not answer yet.".to_owned(),
                    },
                    Slow::No | Slow::Disk => match self.source {
                        PickSource::Changed | PickSource::ChangedAt(_) => {
                            "Git does not answer yet.".to_owned()
                        }
                        PickSource::Comments => "The server does not answer yet.".to_owned(),
                        PickSource::List(_) => "The editor does not answer yet.".to_owned(),
                        PickSource::Symbols | PickSource::Outline | PickSource::Diagnostics => {
                            "The language servers do not answer yet.".to_owned()
                        }
                        _ => {
                            let of = whose.map_or(String::new(), |own| format!(" of {own}"));
                            format!(
                                "The disk{of} does not answer yet. The files come when it does."
                            )
                        }
                    },
                }
            }
            Far::Waits | Far::Runs => return None,
            Far::Done | Far::Cut if !self.missing.is_empty() => {
                let folders: Vec<_> = self.missing.iter().map(written).collect();
                format!("Kea cannot read {}.", folders.join(", "))
            }
            Far::Done | Far::Cut if is_empty && self.question().is_some() => {
                if self
                    .heading
                    .as_ref()
                    .is_some_and(|heading| heading.own_words)
                {
                    return None;
                }
                "No answer has these letters.".to_owned()
            }
            Far::Done | Far::Cut if self.note.is_some() => return self.note.clone(),
            Far::Done | Far::Cut if is_empty => {
                let has_text = self.of.as_ref().is_some_and(|text| !text.trim().is_empty());
                match (self.source, has_text) {
                    (PickSource::Symbols | PickSource::Outline, true) => "No symbol has this name.",
                    (PickSource::Symbols, false) => "Type a few letters of the name.",
                    (PickSource::Outline, false) => "This file has no symbols.",
                    (PickSource::Diagnostics, true) => "No error or warning has these letters.",
                    (PickSource::Diagnostics, false) => {
                        "No errors and no warnings in the open files."
                    }
                    (PickSource::Changed | PickSource::ChangedAt(_), true) => {
                        "No changed file has this name."
                    }
                    (PickSource::Changed | PickSource::ChangedAt(_), false) => {
                        "Nothing changed since the last commit."
                    }
                    (PickSource::Comments, true) => "No comment has these letters.",
                    (PickSource::Comments, false) => "Nobody wrote a comment yet.",
                    (PickSource::List(_), true) => "Nothing in the list has these letters.",
                    (PickSource::List(_), false) => "The list is empty.",
                    (PickSource::Text, true) => "No file has this text.",
                    (PickSource::Text, false) => "Type a word that the line has.",
                    (_, true) => "No file has this name.",
                    (_, false) => "This project has no files.",
                }
                .to_owned()
            }
            Far::Done | Far::Cut => return None,
        })
    }

    /// Whether there is something to see. Before the question is here, the card would only jump.
    pub fn is_ready(&self) -> bool {
        self.question().is_none() || self.heading.is_some() || self.says().is_some()
    }

    /// What the program asks, above the field, and its height. `room`: for all of the card.
    pub fn title(&self, width: f32, room: f32, theme: &Theme) -> Option<(El, f32)> {
        let title = &self.heading.as_ref()?.title;
        if title.is_empty() {
            return None;
        }
        let (_, all) = measure(title, &[], theme.font, Some(width - 2.0 * PAD));
        let height = (all + ABOVE).min(room * 0.4).ceil();
        let says = text(title.clone()).font(theme.font).color(rgb(theme.ink));
        let head = col()
            .key("question")
            .w_full()
            .h(height)
            .px(PAD)
            .pt(ABOVE)
            .child(says.w_full());
        let head = match all + ABOVE > height {
            true => head.scroll(ScrollSpec::default()),
            false => head,
        };
        Some((head, height))
    }

    pub fn place(&self, size: (f32, f32)) -> Place {
        let is_text = matches!(
            self.picked().and_then(|row| self.at_of(row)),
            Some(At::Row(..))
        );
        Place::of(size, self.previews(), is_text)
    }

    /// All below the field, when there is something. `room`: from the top edge of the card on.
    pub fn view(&self, place: &Place, room: f32, theme: &Theme) -> Option<El> {
        let says = self.says();
        let most = room - FIELD;
        let note = if says.is_some() { LINE_HEIGHT } else { 0.0 };
        let rows = |count: usize| count as f32 * LINE_HEIGHT;
        let count = self.total + usize::from(self.own_words().is_some());
        // Without a row there is nothing to look at beside the list. The width stays, so the field never moves, and old
        // rows stay until new ones come: the card changes its height only when the first row comes or the last one goes.
        let stands = if count > 0 {
            place.preview
        } else {
            Stands::Nowhere
        };
        let height = match stands {
            Stands::Beside(_) => rows(TALL).min(most),
            Stands::Nowhere => rows(count.min(MOST)).min(most - note) + note,
            Stands::Below => rows(count.min(FEW)).min(most - note) + note,
        };
        // A row that is cut looks broken at the end of a list that one has not moved.
        let list = ((height - note) / LINE_HEIGHT).floor() * LINE_HEIGHT;
        let all = rows(count);
        let found = col()
            .key("found")
            .role("listbox")
            .label("Found")
            .w_full()
            .h(list.min(all))
            .scroll(ScrollSpec::default())
            .child(self.rows(count, place.list));
        let says = says.map(|says| {
            let says = text(says).font(theme.font).color(rgb(theme.quiet));
            let says = says.min_w(0.0).truncate();
            row()
                .w_full()
                .h(LINE_HEIGHT)
                .px(PAD)
                .items_center()
                .child(says)
        });
        let list = col()
            .w(place.list)
            .h(height)
            .children((count > 0).then_some(found))
            .children(says);
        let whole = match stands {
            Stands::Nowhere => row().w_full().child(list),
            Stands::Beside(width) => {
                let preview = self.preview(width, height, [0.0, 0.0, 0.0, LINE], theme);
                row().w_full().child(list).child(preview)
            }
            Stands::Below => {
                let left = (most - height).min(rows(TALL)).max(0.0);
                let preview = self.preview(place.width, left, [LINE, 0.0, 0.0, 0.0], theme);
                col().w_full().child(list).child(preview)
            }
        };
        (height > 0.0).then_some(whole)
    }

    fn rows(&self, count: usize, width: f32) -> El {
        col()
            .w_full()
            .key("rows")
            .growth(GrowthSpec::default())
            .virtual_rows_key_with(
                count,
                LINE_HEIGHT,
                |_: &Window, at, key: &mut dyn FnMut(&str)| key(&format!("found-{at}")),
                move |s: &Window, at| {
                    let found = s.searches().and_then(|search| {
                        let is_chosen = at == search.at;
                        if search.question().is_some() {
                            return search.answer(at, is_chosen, s.theme());
                        }
                        let row = search.row(at)?;
                        let opens = search.edit(row, false).map(Choice::Edit);
                        let is_here = search.source == PickSource::Outline;
                        let line = line(row, opens, at, is_chosen, is_here, width, s.theme());
                        // With letters, the best match is first, so what has it can be elsewhere.
                        let is_in_order =
                            search.of.as_ref().is_none_or(|text| text.trim().is_empty());
                        let is_inside = is_here && is_in_order && row.within.is_some();
                        Some(line.pl(if is_inside { PAD + SIGN } else { PAD }))
                    });
                    // It comes in a moment.
                    found.unwrap_or_else(|| el().w_full().h(LINE_HEIGHT))
                },
            )
            .virtual_rows_version(count)
            .on_visible_rows(|s: &mut Window, rows| {
                if let Some(search) = s.search_mut() {
                    search.shows(rows);
                }
                false
            })
    }

    /// A row of a question, or at last the words of the person.
    fn answer(&self, at: usize, is_chosen: bool, theme: &Theme) -> Option<El> {
        let row = self.row(at);
        let words = self.own_words().filter(|_| at == self.total);
        let (says, marks, reply) = match (row, words) {
            (Some(row), _) => {
                let marks = row.marks.iter();
                let marks = marks.map(|(from, to)| (*from as usize, *to as usize));
                (row.text.clone(), marks.collect(), Reply::Row(row.row?))
            }
            (None, Some(words)) => (format!("Answer “{words}”"), Vec::new(), Reply::Words(words)),
            (None, None) => return None,
        };
        let question = self.question()?;
        let opens = Choice::Answer(question, reply);
        let quiet = |says: String| text(says).font(theme.font).color(rgb(theme.quiet));
        let recommended = row.is_some_and(|row| row.recommended);
        let recommended = recommended.then(|| quiet("recommended".to_owned()).nowrap());
        let detail = row.and_then(|row| row.detail.clone());
        let label = [Some(says.clone()), detail.clone()].into_iter().flatten();
        let label = label.chain(recommended.is_some().then(|| "recommended".to_owned()));
        // The words of all rows stand below each other.
        let has_icons = self.rows.iter().any(|row| row.file.is_some());
        let file = row.and_then(|row| row.file.as_ref());
        let shown = file.map(|file| icon(sign(&written(file)), layout::icon::FULL));
        let whole = self::row()
            .key(format!("found-{at}"))
            .role("option")
            .label(label.collect::<Vec<_>>().join(", "))
            .on_press(move |s: &mut Window, tx: &mut Tx| s.pick(opens.clone(), tx));
        let marks = spans(&says, &marks, theme.active);
        let says = rich(says, marks).font(theme.font).color(rgb(theme.ink));
        let whole = one_of(whole, is_chosen, theme)
            .children(has_icons.then(|| el().size(SIGN, SIGN).center().children(shown)))
            .child(says.grow(1.0).min_w(0.0).truncate())
            // A long one gives way to the words of the row.
            .children(detail.map(|detail| quiet(detail).min_w(0.0).truncate()))
            .children(recommended);
        Some(whole)
    }

    fn preview(&self, width: f32, height: f32, line: [f32; 4], theme: &Theme) -> El {
        let card = col()
            .w(width)
            .min_w(0.0)
            .h(height)
            // The chosen line does not cover the one between the list and this.
            .pl(line[3])
            .pt(line[0])
            .border_sides(
                line.map(|side| side.min(crate::layout::HAIR)),
                crate::ground::hair(theme),
            );
        if self.picked().is_some_and(|row| self.at_of(row).is_none()) {
            let why = match self.source {
                PickSource::Changed | PickSource::ChangedAt(_) => "This file is deleted.",
                _ => "This line names no file.",
            };
            let why = text(why).font(theme.font).color(rgb(theme.quiet));
            return card.child(el().px(PAD).pt(8.0).child(why));
        }
        let Some((at, preview)) = &self.preview else {
            return card;
        };
        // The rows are of the text from before for a moment, and so is the preview.
        let is_it = |row: &&PickRow| self.at_of(row).as_ref() == Some(at);
        // The chosen one first: two errors can be in one line.
        let row = self.picked().into_iter().chain(&self.rows).find(is_it);
        let path = row.map(|row| match (self.question(), &row.file) {
            (Some(_), Some(file)) => written(file),
            (Some(_), None) => row.text.clone(),
            (None, _) => row.detail.as_ref().unwrap_or(&row.text).clone(),
        });
        let path = from_end(
            &path.unwrap_or_default(),
            width - 2.0 * PAD - LINE,
            theme.font,
        );
        let head = text(path).font(theme.font).color(rgb(theme.quiet));
        let head = self::row()
            .h(LINE_HEIGHT)
            .px(PAD)
            .items_center()
            .child(head);
        // The row has the name of the file already, but often not the end of a message.
        let message = row.filter(|_| self.source == PickSource::Diagnostics);
        let (head, tall) = match message {
            Some(row) => {
                let lines = wrapped(&row.text, width - 2.0 * PAD - LINE, theme);
                let tall = lines.len() as f32 * theme.font.line_height + 2.0 * GAP;
                let line = |line| text(line).font(theme.font).color(rgb(theme.ink)).truncate();
                let lines = col().children(lines.into_iter().map(line));
                (lines.h(tall).px(PAD).py(GAP), tall)
            }
            None => (head, LINE_HEIGHT),
        };
        let (first, rows) = match preview {
            Preview::Lines { first, rows } => (*first, rows),
            Preview::Nothing(why) => {
                let why = text(*why).font(theme.font).color(rgb(theme.quiet));
                return card.child(head).child(el().px(PAD).pt(8.0).child(why));
            }
        };
        let font = theme.mono;
        if let At::Row(..) = at {
            // All of it: it can be a message that goes out.
            let all = text(rows.join("\n"))
                .font(font)
                .color(rgb(theme.ink))
                .wrap();
            let all = col().w_full().px(PAD).child(all.w_full());
            let all = all.key("preview").h(height - tall);
            return card.child(head).child(all.scroll(ScrollSpec::default()));
        }
        let fits = ((height - tall) / font.line_height).floor().max(1.0) as usize;
        let chosen = at
            .line()
            .and_then(|line| usize::try_from(line.checked_sub(first)?).ok());
        // The line is in the middle, or as near to it as the ends allow.
        let from = chosen.map_or(0, |at| at.saturating_sub(fits / 2));
        let from = from.min(rows.len().saturating_sub(fits));
        let last = first + rows.len() as u64;
        let numbers = advance(&last.to_string(), font).ceil();
        // The letters of an answer mean nothing in its file.
        let row = row.filter(|_| self.question().is_none());
        let marks: Vec<String> = row.map(marked).unwrap_or_default();
        let colours = self.colours.as_ref().filter(|(of, _)| of == at);
        let painted = Painted::new(colours.map(|(_, colours)| colours), theme);
        let lines = rows.iter().enumerate().skip(from).take(fits);
        let lines = lines.map(|(nth, line)| {
            let is_chosen = Some(nth) == chosen;
            let number = text((first + nth as u64).to_string()).font(font);
            let number = number.color(rgb(if is_chosen { theme.ink } else { theme.quiet }));
            let found = match is_chosen {
                true => all_of(line, &marks),
                false => Vec::new(),
            };
            let (spans, behind) = painted.spans(nth, line, is_chosen, &found);
            let behind = behind.into_iter().map(|(from, to, color)| {
                let [from, to] = [from, to].map(|at| advance(&line[..at], font));
                let mark = el().absolute(from, 0.0).size(to - from, font.line_height);
                mark.fill(rgb(color))
            });
            let behind: Vec<_> = behind.collect();
            let line = rich(line.clone(), spans).font(font).color(rgb(theme.ink));
            let whole = self::row()
                .w_full()
                .h(font.line_height)
                .px(PAD)
                .gap(PAD)
                .child(self::row().w(numbers).justify_end().child(number))
                .child(
                    // A long line goes on, and does not end here. Only its text fades.
                    el().grow(1.0)
                        .min_w(0.0)
                        .clip_fade_x_edges(0.0, 2.0 * PAD)
                        .children(behind)
                        .child(line.nowrap()),
                );
            match is_chosen {
                true => whole.fill(rgb(theme.grounds.floats.chosen.over(theme.floats))),
                false => whole,
            }
        });
        card.child(head).children(lines)
    }
}

/// `is_here`: all rows are of one file. `width`: of the whole row.
fn line(
    row: &PickRow,
    opens: Option<Choice>,
    at: usize,
    is_chosen: bool,
    is_here: bool,
    width: f32,
    theme: &Theme,
) -> El {
    let name = row.detail.as_ref().unwrap_or(&row.text);
    // A line of a list can be only a text.
    let is_file = row.file.is_some() || row.kind.as_deref() == Some("deleted");
    let split = name.rsplit_once('/').filter(|_| is_file);
    let (folder, name) = split.unwrap_or(("", name));
    let place = match row.line {
        Some(line) if is_here => line.to_string(),
        Some(line) => format!("{name}:{line}"),
        None => folder.to_owned(),
    };
    let whole = self::row()
        .key(format!("found-{at}"))
        .role("option")
        .label(format!(
            "{}, {place}{}",
            if row.line.is_some() { &row.text } else { name },
            row.kind
                .as_ref()
                .map_or(String::new(), |kind| format!(", {kind}"))
        ))
        .on_press(move |s: &mut Window, tx: &mut Tx| {
            if let Some(opens) = &opens {
                s.pick(opens.clone(), tx);
            }
        });
    let mark = row.kind.as_deref().and_then(|kind| mark(kind, theme));
    // A language server writes the kind of a symbol so.
    let symbol = (row.kind.as_deref()).filter(|kind| kind.starts_with(char::is_uppercase));
    let shown = match (mark, symbol) {
        (Some((mark, color)), _) => gutter::sign(mark, color),
        (None, Some(kind)) => icon(
            kinds::sign(kind).unwrap_or(&kinds::FIELD),
            layout::icon::SMALL,
        )
        .color(rgb(theme.quiet)),
        (None, None) => icon(File::of(name).icon(), layout::icon::FULL),
    };
    let whole = one_of(whole, is_chosen, theme).child(el().size(SIGN, SIGN).center().child(shown));
    let room = width - 2.0 * PAD - SIGN - GAP;
    let quiet = |says: String| text(says).font(theme.font).color(rgb(theme.quiet)).nowrap();
    if row.line.is_some() {
        let place = from_end(&place, room * 0.4, theme.font);
        let room = room - GAP - advance(&place, theme.font).ceil();
        // A message is a sentence, and all others are code.
        let font = if mark.is_some() {
            theme.font
        } else {
            theme.mono
        };
        let (says, marks) = around(row, (room / advance("0", font)) as usize);
        let marks = spans(&says, &marks, theme.active);
        let says = rich(says, marks).font(font).color(rgb(theme.ink));
        return whole
            .child(says.grow(1.0).min_w(0.0).truncate())
            .child(quiet(place));
    }
    let letter = row.kind.as_deref().and_then(|kind| letter(kind, theme));
    let letter = letter.map(|(letter, color)| text(letter).font(theme.mono).color(rgb(color)));
    let room = room
        - letter
            .as_ref()
            .map_or(0.0, |_| GAP + advance("M", theme.mono).ceil());
    // The marks count from the start of the folder.
    let before = row.text.chars().count() - name.chars().count();
    let marks = row
        .marks
        .iter()
        .map(|(from, to)| (*from as usize, *to as usize));
    let of_name = marks.clone().filter(|(_, to)| *to > before);
    let of_name: Vec<_> = of_name
        .map(|(from, to)| (from.max(before) - before, to - before))
        .collect();
    let shown = rich(name.to_owned(), spans(name, &of_name, theme.active)).font(theme.font);
    let left = room - GAP - advance(name, theme.font).ceil();
    let cut = from_end(folder, left, theme.font);
    // The letters that went, but for the dots in their place.
    let gone = folder.chars().count() + usize::from(cut != folder) - cut.chars().count();
    let dots = usize::from(cut != folder);
    let of_folder = marks.filter_map(|(from, to)| {
        let to = to.min(before.saturating_sub(1)).checked_sub(gone)?;
        let from = from.saturating_sub(gone).max(dots);
        (from < to).then_some((from, to))
    });
    let of_folder: Vec<_> = of_folder.collect();
    let marks = spans(&cut, &of_folder, theme.active);
    let folder = rich(cut, marks).font(theme.font).color(rgb(theme.quiet));
    whole
        .child(shown.color(rgb(theme.ink)).max_w(room).truncate())
        .child(folder.nowrap())
        .child(el().grow(1.0).min_w(0.0))
        .children(letter)
}

/// How bad it is, as beside a line in the editor.
fn mark(kind: &str, theme: &Theme) -> Option<(Mark, Rgb)> {
    let (mark, group) = match kind {
        "error" => (Mark::Error, "DiagnosticError"),
        "warning" => (Mark::Warning, "DiagnosticWarn"),
        "info" => (Mark::Information, "DiagnosticInfo"),
        "hint" => (Mark::Hint, "DiagnosticHint"),
        _ => return None,
    };
    let color = Look::of_group(group, theme).color.unwrap_or(theme.ink);
    Some((mark, color))
}

/// A message in lines that fit, at most eight.
fn wrapped(message: &str, width: f32, theme: &Theme) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in message.split_whitespace() {
        let last = lines.last_mut().unwrap();
        let longer = format!("{last} {word}");
        if last.is_empty() {
            word.clone_into(last);
        } else if lines.len() == 8 || advance(&longer, theme.font) <= width {
            *lines.last_mut().unwrap() = longer;
        } else {
            lines.push(word.to_owned());
        }
    }
    lines
}

/// What Git says of a file, in the colour of a changed line in the editor.
fn letter(kind: &str, theme: &Theme) -> Option<(&'static str, Rgb)> {
    let (letter, group) = match kind {
        "new" => ("A", "Added"),
        "changed" => ("M", "Changed"),
        "deleted" => ("D", "Removed"),
        "conflict" => ("U", "DiagnosticError"),
        _ => return None,
    };
    let color = Look::of_group(group, theme).color.unwrap_or(theme.ink);
    Some((letter, color))
}

/// The letters that matched, in this colour. `marks`: in characters.
fn spans(text: &str, marks: &[(usize, usize)], color: Rgb) -> Vec<Span> {
    let byte = |at: usize| {
        text.char_indices()
            .nth(at)
            .map_or(text.len(), |(byte, _)| byte)
    };
    let spans = marks.iter().map(|(from, to)| (byte(*from), byte(*to)));
    let spans = spans.filter(|(from, to)| from < to);
    spans
        .map(|(from, to)| Span::new(from, to).color(rgb(color)))
        .collect()
}

fn written(path: &Text) -> String {
    let path: OsString = path.clone().into();
    path.to_string_lossy().into_owned()
}

/// The end of a path that is too long, because its last folders say the most.
fn from_end(path: &str, room: f32, font: TextStyle) -> String {
    if advance(path, font) <= room {
        return path.to_owned();
    }
    let mut starts = path.char_indices().skip(1).map(|(at, _)| at);
    let cut = |at: usize| format!("…{}", &path[at..]);
    let fits = starts.find(|at| advance(&cut(*at), font) <= room);
    fits.map(cut).unwrap_or_default()
}

/// A line that begins so late that its match shows, in so many cells.
fn around(row: &PickRow, cells: usize) -> (String, Vec<(usize, usize)>) {
    let marks = row
        .marks
        .iter()
        .map(|(from, to)| (*from as usize, *to as usize));
    let end = row.marks.first().map_or(0, |(_, to)| *to as usize);
    // With some of what comes after it.
    let gone = (end + 8).saturating_sub(cells);
    let gone = gone.min(row.marks.first().map_or(0, |(from, _)| *from as usize));
    if gone < 2 {
        return (row.text.clone(), marks.collect());
    }
    let says: String = std::iter::once('…')
        .chain(row.text.chars().skip(gone))
        .collect();
    let marks = marks.filter(|(from, _)| *from >= gone);
    (
        says,
        marks
            .map(|(from, to)| (from - gone + 1, to - gone + 1))
            .collect(),
    )
}

/// What matched in a line.
fn marked(row: &PickRow) -> Vec<String> {
    let marks = row.marks.iter();
    let part = |from: u32, to: u32| {
        let chars = row.text.chars().skip(from as usize);
        chars.take((to - from) as usize).collect()
    };
    marks.map(|(from, to)| part(*from, *to)).collect()
}

/// Each place of these words in a line. The line of a preview has other blanks before it than that of a row.
fn all_of(line: &str, words: &[String]) -> Vec<(usize, usize)> {
    let chars = |byte: usize| line[..byte].chars().count();
    let mut words: Vec<_> = words.iter().filter(|word| !word.is_empty()).collect();
    words.sort();
    words.dedup();
    let found = words
        .into_iter()
        .flat_map(|word| line.match_indices(&word[..]));
    found
        .map(|(at, word)| (chars(at), chars(at + word.len())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str, marks: &[(u32, u32)]) -> PickRow {
        PickRow {
            text: text.to_owned(),
            marks: marks.to_vec(),
            file: Some(Text::Utf8("/x".to_owned())),
            line: Some(1),
            ..PickRow::default()
        }
    }

    #[test]
    fn a_long_line_begins_so_late_that_its_match_shows() {
        let long = found("one two three four éneedle five", &[(20, 26)]);
        let (says, marks) = around(&long, 20);
        let (from, to) = marks[0];
        let shown: String = says.chars().skip(from).take(to - from).collect();
        assert!(says.starts_with('…') && to <= 20, "{says}");
        assert_eq!(shown, "needle");
        let short = found("a needle", &[(2, 8)]);
        assert_eq!(around(&short, 20), ("a needle".to_owned(), vec![(2, 8)]));
    }
}
