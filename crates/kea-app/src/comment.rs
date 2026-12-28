//! Comments on lines of a file: the card to write one, beside its lines, and how one looks below them.

use kea_client::{CommentId, CommentState, Content, PaneId, TabId, Text};
use rune::text::measure;
use rune::{El, Key, KeyEvent, TextEdit, TextStyle, Tx, auto_grow, col, el, row, text, text_input};
use serde_json::{Map, Value, json};

use crate::draw::{floating, rgb};
use crate::editor::Noted;
use crate::layout::{LINE, Rect, TITLE};
use crate::leader::Leader;
use crate::link::{Answer, Ended, clean};
use crate::machine::{At, On};
use crate::panel::{ABOVE, PAD};
use crate::running::What;
use crate::theme::Theme;
use crate::window::{Hears, Window};
use kea_client::theme::mix;

const WIDEST: f32 = 560.0;
/// A field with more lines scrolls.
const MOST: usize = 10;
/// Between the card and its lines, and around it.
const BESIDE: f32 = 6.0;
const GONE: &str = "Its lines are deleted";
const LOST: &str = "Not saved: Not connected. Enter tries again.";
const OTHER: &str =
    "The lines changed while you wrote. Enter saves it at the place that is marked now.";

/// Where a comment is written: the machine, the file, and the line.
pub type Place = (At, Text, u64);

/// The card. Enter and an empty text close it for good, and all else keeps a draft.
pub struct Writing {
    pub pane: On<PaneId>,
    /// What it says in an empty field.
    about: String,
    place: Place,
    /// The one that it changes.
    edits: Option<CommentId>,
    /// As it was saved.
    before: String,
    typed: TextEdit,
    /// The line with the cursor, by which one knows that an agent changed the lines below the card.
    under: String,
    saves: Saves,
}

/// The card stays until the server has the text. `No` becomes `Sent` with Enter, and that ends the card, or becomes
/// `Failed`, which Enter tries again.
enum Saves {
    No,
    Sent(Answer),
    /// And why.
    Failed(String),
}

impl Writing {
    #[cfg(test)]
    pub fn new(pane: On<PaneId>, says: &str) -> Writing {
        Writing {
            pane,
            about: String::new(),
            place: (pane.machine, Text::Utf8("/shop/a.rs".to_owned()), 1),
            edits: None,
            before: String::new(),
            typed: TextEdit::new(says),
            under: String::new(),
            saves: Saves::No,
        }
    }

    /// The key that opened it is still held.
    pub fn is_held(&self, key: &Key) -> bool {
        matches!(key, Key::Text(_)) && self.typed.text == self.before
    }

    /// Below the lines, or above them when there is no room. `own`: the pane. `lines`: where they are.
    pub fn view(&self, own: Rect, lines: Rect, theme: &Theme) -> El {
        let theme = &theme.on(&theme.grounds.floats);
        let (left, top, bottom) = (lines.x, lines.y, lines.y + lines.h);
        let width = WIDEST.min(lines.w).max(200.0).floor();
        let font = TextStyle {
            weight: theme.font.weight,
            ..theme.question
        };
        let (_, height) = measure(&self.typed.text, &[], font, Some(width - 2.0 * PAD));
        let line = font.line_px();
        let failed = match &self.saves {
            Saves::Failed(why) => Some((
                why,
                measure(why, &[], theme.font, Some(width - 2.0 * PAD)).1,
            )),
            Saves::No | Saves::Sent(_) => None,
        };
        let says = failed.map_or(0.0, |(_, height)| height.ceil());
        let height = height.clamp(line, MOST as f32 * line) + 2.0 * ABOVE + says;
        let (first, last) = (own.y + TITLE, own.y + own.h - BESIDE - height);
        let y = match () {
            () if bottom <= last => bottom,
            () if top - height >= first => top - height,
            () => last.max(first),
        };
        let field = text_input(&self.typed, font)
            .key("comment")
            .label("Comment")
            .w_full()
            .color(rgb(theme.ink))
            .caret_color(rgb(theme.ink))
            .caret_blink(false)
            .selection_color(rgb(theme.selection))
            .placeholder(&self.about, rgb(theme.quiet))
            .no_focus_ring()
            .on_edit_opt(|s: &mut Window| match &mut s.hears {
                // What comes after Enter is not for the card.
                Hears::Comment(writing) if !matches!(writing.saves, Saves::Sent(_)) => {
                    Some(&mut writing.typed)
                }
                _ => None,
            })
            .on_input_key(|s: &mut Window, event: &KeyEvent, _| {
                let is_escape = event.key == Key::Escape;
                if is_escape {
                    s.hear(Hears::Leader(Leader::Ended));
                }
                is_escape
            })
            .on_submit(|s: &mut Window, _: &mut Tx| s.save_comment());
        let card = col()
            .role("dialog")
            .label("Comment")
            .key("comment-card")
            .absolute(left.round() - LINE, y.round() - LINE)
            .w(width + 2.0 * LINE)
            .padding(LINE);
        let inside = el().w_full().px(PAD).py(ABOVE);
        let why = failed.map(|(why, _)| {
            text(why.clone())
                .font(theme.font)
                .color(rgb(theme.quiet))
                .wrap()
        });
        let inside = inside.child(
            col()
                .w_full()
                .child(auto_grow(field, 1, MOST))
                .children(why),
        );
        floating(card, theme).child(inside)
    }
}

/// One row of a comment below its lines in the source. `ends`: it is the last one.
pub fn row_of(
    noted: &Noted,
    ends: bool,
    (x, y): (f32, f32),
    (width, h): (f32, f32),
    theme: &Theme,
) -> El {
    // A thin gap parts it from the code and from the next one.
    let top = if noted.begins { 2.0 } else { 0.0 };
    let height = h - top - if ends { 2.0 } else { 0.0 };
    let font = TextStyle {
        size: theme.font.size.min(h * 0.7),
        ..theme.font
    };
    let says = text(noted.text.clone()).font(font).nowrap();
    let band = strip(says, noted.is_gone && noted.begins, (width, height), theme);
    band.items_center().absolute(x, y + top)
}

/// A whole comment on the page of a Markdown file, and its height.
pub fn band(says: &str, is_gone: bool, width: f32, theme: &Theme) -> (El, f32) {
    let (_, height) = measure(says, &[], theme.font, Some(width - 2.0 * PAD));
    let height = height.ceil() + 2.0 * BESIDE;
    let says = text(says.to_owned()).font(theme.font).wrap();
    (
        strip(says, is_gone, (width, height), theme).py(BESIDE),
        height,
    )
}

fn strip(says: El, is_gone: bool, (width, height): (f32, f32), theme: &Theme) -> El {
    let gone = is_gone.then(|| text(GONE).font(theme.font).color(rgb(theme.quiet)).nowrap());
    let ink = rgb(mix(theme.ink, theme.quiet, 0.6));
    let band = row().size(width, height).px(PAD).gap(PAD);
    let band = band.fill(rgb(theme.grounds.header));
    band.child(says.color(ink).grow(1.0).min_w(0.0))
        .children(gone)
}

impl Window {
    /// Opens the card for the selected lines, or for the line with the cursor. On one that has a comment, it changes that.
    pub fn write_comment(&mut self, now: f64) {
        let Some(pane) = self.focus() else {
            return;
        };
        let Some(What::Editor(editor)) = self.what(pane) else {
            return;
        };
        let (line, selects, under) = (editor.line(), editor.selects(), editor.under());
        let Some(shown) = self.shown_pane(pane) else {
            return;
        };
        let (Content::Editor(kea_client::Editor { file, help, .. }), Some(line)) =
            (&shown.content, line)
        else {
            return;
        };
        let file = file.clone();
        // A list of files has a name too, but no path.
        if *help || !matches!(&file, Text::Utf8(path) if path.starts_with('/')) {
            return self.complain("Only the lines of a file can have a comment.", now);
        }
        let about = match selects {
            true => "Comment on the selected text".to_owned(),
            false => format!("Comment on line {line}"),
        };
        let is_here = |one: &&kea_client::Comment| {
            one.state != CommentState::Sent
                && one.file == file
                && (one.first..=one.last).contains(&line)
        };
        let project = self.project().map(|(project, _)| project.id.clone());
        let old = project.filter(|_| !selects);
        let old = old.and_then(|project| project.comments.iter().rfind(is_here).cloned());
        let place = (
            pane.machine,
            file,
            old.as_ref().map_or(line, |old| old.first),
        );
        let before = old.as_ref().map_or(String::new(), |old| old.text.clone());
        let says = self.drafts.remove(&place).unwrap_or_else(|| before.clone());
        let mut typed = TextEdit::new(&says);
        typed.focused = true;
        self.composed.clear();
        self.hear(Hears::Comment(Box::new(Writing {
            pane,
            about,
            place,
            edits: old.map(|old| old.id),
            before,
            typed,
            under,
            saves: Saves::No,
        })));
    }

    /// When the comments are in the prompt of an agent, it gets the keys.
    pub fn goes_to_agent(&mut self, tx: &mut Tx) {
        let Some((machine, answer)) = &mut self.sends else {
            return;
        };
        let (machine, ended) = (*machine, answer.take());
        if ended.is_some() {
            self.sends = None;
        }
        if let Some(Ended::Did(sent)) = ended {
            let id = |name: &str| sent.get(name).and_then(Value::as_u64);
            if let (Some(tab), Some(pane)) = (id("tab"), id("pane")) {
                self.go(machine.on(TabId(tab)), Some(machine.on(PaneId(pane))), tx);
            }
        }
    }

    /// Whoever else hears the keys now: what somebody wrote stays for the next time.
    pub fn keep_draft(&mut self, writing: Writing) {
        let says = writing.typed.text.clone();
        if says != writing.before && !says.trim().is_empty() {
            self.drafts.insert(writing.place, says);
        }
    }

    /// Enter. An empty text takes the comment away.
    pub fn save_comment(&mut self) {
        let Hears::Comment(writing) = &self.hears else {
            return;
        };
        if matches!(writing.saves, Saves::Sent(_)) {
            return;
        }
        let says = writing.typed.text.trim_end().to_owned();
        if says == writing.before.trim_end() {
            return self.hears = Hears::Leader(Leader::Ended);
        }
        let (pane, edits) = (writing.pane, writing.edits);
        let is_new = edits.is_none();
        let under = match self.what(pane) {
            Some(What::Editor(editor)) if is_new => Some(editor.under()),
            _ => None,
        };
        if let (Hears::Comment(writing), Some(under)) = (&mut self.hears, under)
            && writing.under != under
        {
            writing.under = under;
            return writing.saves = Saves::Failed(OTHER.to_owned());
        }
        let args = [
            ("text", json!(says)),
            ("pane", json!(pane.id)),
            ("replaces", json!(edits)),
        ];
        let args = Map::from_iter(args.map(|(name, value)| (name.to_owned(), value)));
        // The card says itself what goes wrong, and not the pane.
        let answer = self.call("comment.add", pane.machine, None, args);
        let Hears::Comment(writing) = &mut self.hears else {
            return;
        };
        writing.saves = answer.map_or_else(|| Saves::Failed(LOST.to_owned()), Saves::Sent);
    }

    /// Whether the server answered just now, or the card has no place any more.
    pub fn is_comment_saved(&mut self) -> bool {
        let Hears::Comment(writing) = &mut self.hears else {
            return false;
        };
        let ended = match &mut writing.saves {
            Saves::Sent(answer) => answer.take(),
            Saves::No | Saves::Failed(_) => None,
        };
        let pane = writing.pane;
        match ended {
            Some(Ended::Did(_)) => self.hears = Hears::Leader(Leader::Ended),
            Some(Ended::Refused(refused)) => {
                writing.saves = Saves::Failed(format!("Not saved: {}.", clean(&refused.why)));
            }
            Some(Ended::Lost) => writing.saves = Saves::Failed(LOST.to_owned()),
            // The text is a draft then.
            None if self.shown_pane(pane).is_none() => self.hear(Hears::Leader(Leader::Off)),
            None => return false,
        }
        true
    }
}
