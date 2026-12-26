//! Comments on lines of a file: the card to write one, beside its lines, and how one looks below them.

use kea_client::{CommentId, CommentState, Content, PaneId, TabId, Text};
use rune::text::measure;
use rune::{El, Key, KeyEvent, TextEdit, TextStyle, Tx, auto_grow, col, el, row, text, text_input};
use serde_json::{Map, Value, json};

use crate::draw::{AROUND, floating, rgb};
use crate::editor::Noted;
use crate::layout::{LINE, Rect, TITLE};
use crate::leader::Leader;
use crate::link::Ended;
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
}

impl Writing {
    /// The key that opened it is still held.
    pub fn is_held(&self, key: &Key) -> bool {
        matches!(key, Key::Text(_)) && self.typed.text == self.before
    }

    /// Below the lines, or above them when there is no room. `own`: the pane. `lines`: where they are.
    pub fn view(&self, own: Rect, lines: Rect, theme: &Theme) -> El {
        let (left, top, bottom) = (lines.x, lines.y, lines.y + lines.h);
        let width = WIDEST.min(lines.w).max(200.0).floor();
        let font = TextStyle {
            weight: theme.font.weight,
            ..theme.question
        };
        let (_, height) = measure(&self.typed.text, &[], font, Some(width - 2.0 * PAD));
        let line = font.line_px();
        let height = height.clamp(line, MOST as f32 * line) + 2.0 * ABOVE;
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
            .selection_color(rgb(theme.selected))
            .placeholder(&self.about, rgb(theme.quiet))
            .no_focus_ring()
            .on_edit_opt(|s: &mut Window| match &mut s.hears {
                Hears::Comment(writing) => Some(&mut writing.typed),
                _ => None,
            })
            .on_input_key(|s: &mut Window, event: &KeyEvent, _| {
                let is_escape = event.key == Key::Escape;
                if is_escape {
                    s.hear(Hears::Leader(Leader::Ended));
                }
                is_escape
            })
            .on_submit(|s: &mut Window, tx: &mut Tx| s.save_comment(tx));
        let card = col()
            .role("dialog")
            .label("Comment")
            .key("comment-card")
            .absolute(left.round() - LINE, y.round() - LINE)
            .w(width + 2.0 * LINE)
            .padding(LINE);
        let inside = el().w_full().px(PAD).py(ABOVE);
        floating(card, AROUND, theme).child(inside.child(auto_grow(field, 1, MOST)))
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
    let band = band.fill(rgb(mix(theme.ink, theme.surface, 0.07)));
    band.child(says.color(ink).grow(1.0).min_w(0.0))
        .children(gone)
}

impl Window {
    /// Opens the card for the selected lines, or for the line with the cursor. On one that has a comment, it changes that.
    pub fn write_comment(&mut self) {
        let Some(pane) = self.focus() else {
            return;
        };
        let Some(What::Editor(editor)) = self.what(pane) else {
            return;
        };
        let (line, selects) = (editor.line(), editor.selects());
        let Some(shown) = self.shown_pane(pane) else {
            return;
        };
        let (Content::Editor(kea_client::Editor { file, .. }), Some(line)) = (&shown.content, line)
        else {
            return;
        };
        let file = file.clone();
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
    fn save_comment(&mut self, tx: &mut Tx) {
        let Hears::Comment(writing) = &self.hears else {
            return;
        };
        let says = writing.typed.text.trim_end();
        if says != writing.before.trim_end() {
            let pane = writing.pane;
            let args = [
                ("text", json!(says)),
                ("pane", json!(pane.id)),
                ("replaces", json!(writing.edits)),
            ];
            let args = args.map(|(name, value)| (name.to_owned(), value));
            let sent = self.call(
                "comment.add",
                pane.machine,
                Some(pane),
                Map::from_iter(args),
            );
            // The text stays in its card then.
            if sent.is_none() {
                return self.complain("The comment is not saved: Not connected.", tx.clock());
            }
        }
        self.hears = Hears::Leader(Leader::Ended);
    }
}
