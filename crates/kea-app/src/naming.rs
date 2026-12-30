//! The name of a pane, which a person writes into its title.

use kea_client::PaneId;
use rune::text::advance;
use rune::{El, Key, KeyEvent, TextEdit, TextStyle, text_input};
use serde_json::json;

use crate::agent;
use crate::draw::rgb;
use crate::leader::Leader;
use crate::link::{Answer, Ended, about, clean};
use crate::machine::On;
use crate::theme::Theme;
use crate::window::{Hears, Window};

/// The most characters of a name, as the server has it.
const LONGEST: usize = 40;
/// Room for the caret after the last letter.
const CARET: f32 = 2.0;
/// Also where the title has no room. A field without a width gets no keys.
pub const NARROWEST: f32 = 24.0;

/// The field in the title. Enter and a click elsewhere keep what is in it, and Escape does not.
pub struct Naming {
    pub pane: On<PaneId>,
    typed: TextEdit,
    /// The title when it opened. The same again is no name that somebody gave.
    before: String,
}

/// The new name shows at once. `Sent` becomes `No` when the server has it too, or refused it.
pub enum Renamed {
    No,
    /// `None`: the pane has no name any more.
    Sent(On<PaneId>, Option<String>, Answer),
}

impl Naming {
    fn new(pane: On<PaneId>, before: String) -> Naming {
        let mut typed = TextEdit::new(&before);
        typed.set_selection(0, before.len());
        typed.focused = true;
        Naming {
            pane,
            typed,
            before,
        }
    }

    /// The key that opened it is still held, and does nothing in it.
    pub fn is_held(&self, key: &Key) -> bool {
        match key {
            Key::Enter => true,
            Key::Text(_) => self.typed.range() == (0, self.typed.text.len()),
            _ => false,
        }
    }

    /// In the place of the title, and as wide as its text. `runs`: the title without a name.
    pub fn field(&self, runs: String, font: TextStyle, room: f32, theme: &Theme) -> El {
        let text = advance(&self.typed.text, font).max(advance(&runs, font));
        text_input(&self.typed, font)
            .key("name")
            .label("Name of this pane")
            .single_line()
            .max_len(LONGEST)
            .w((text + CARET).min(room.max(NARROWEST)))
            .min_w(NARROWEST)
            .color(rgb(theme.ink))
            .caret_color(rgb(theme.ink))
            .caret_blink(false)
            .selection_color(rgb(theme.selection))
            .placeholder(runs, rgb(theme.quiet))
            .no_focus_ring()
            .on_edit_opt(|s: &mut Window| match &mut s.hears {
                Hears::Name(naming) => Some(&mut naming.typed),
                Hears::Leader(_)
                | Hears::Panel(_)
                | Hears::Comment(_)
                | Hears::Field(..)
                | Hears::Filter(_)
                | Hears::NewProject(_)
                | Hears::Closing(_)
                | Hears::Gallery(_) => None,
            })
            .on_input_key(|s: &mut Window, event: &KeyEvent, _| {
                let is_escape = event.key == Key::Escape;
                if is_escape {
                    s.hears = Hears::Leader(Leader::Ended);
                }
                is_escape
            })
            .on_submit(|s: &mut Window, _| s.hear(Hears::Leader(Leader::Ended)))
    }
}

impl Window {
    /// Opens the field, with all of the title chosen.
    pub fn name_pane(&mut self, pane: On<PaneId>) {
        let Some(shown) = self.shown_pane(pane) else {
            return;
        };
        let runs = || agent::runs(&shown.content, self.agent(Some(pane)));
        let title = self.name_of(pane, shown).unwrap_or_else(runs);
        self.composed.clear();
        self.hear(Hears::Name(Box::new(Naming::new(pane, title))));
    }

    /// Who hears the keys now. A name that somebody writes is kept.
    pub fn hear(&mut self, next: Hears) {
        match std::mem::replace(&mut self.hears, next) {
            Hears::Name(naming) => self.rename(*naming),
            Hears::Comment(writing) => self.keep_draft(*writing),
            Hears::Field(pane, name) => {
                if let Some(typed) = self.field_of_view(pane, &name) {
                    typed.focused = false;
                }
            }
            // A menu with a filter is there as long as one can type in it.
            Hears::Filter(pane) => {
                if let Some(view) = self.views.iter_mut().find(|view| view.id == pane) {
                    view.close();
                }
            }
            Hears::NewProject(dialog) => self.keep_project(*dialog),
            // The box that waits for a folder from it.
            Hears::Panel(mut panel) => {
                if let Some(dialog) = panel.waiting_project() {
                    self.keep_project(dialog);
                }
            }
            Hears::Leader(_) | Hears::Closing(_) | Hears::Gallery(_) => {}
        }
    }

    fn rename(
        &mut self,
        Naming {
            pane,
            typed,
            before,
        }: Naming,
    ) {
        let name = typed.text.trim();
        let has_name = (self.shown_pane(pane)).is_some_and(|shown| shown.name.is_some());
        if name == before || name.is_empty() && !has_name {
            return;
        }
        let mut args = about(pane.id);
        args.insert("name".to_owned(), json!(name));
        match self.call("pane.rename", pane.machine, Some(pane), args) {
            Some(answer) => {
                let name = (!name.is_empty()).then(|| name.to_owned());
                self.renamed = Renamed::Sent(pane, name, answer);
            }
            None => self.complain("The name is as it was: Not connected.", self.typed_at),
        }
    }

    /// The name of a pane, also one that the server does not have yet.
    pub fn name_of(&self, id: On<PaneId>, pane: &kea_client::Pane) -> Option<String> {
        match &self.renamed {
            Renamed::Sent(renamed, name, _) if *renamed == id => name.clone(),
            Renamed::Sent(..) | Renamed::No => Some(pane.name.as_ref()?.as_str().to_owned()),
        }
    }

    /// Whether the answer of the server came just now.
    pub fn is_named(&mut self) -> bool {
        let Renamed::Sent(pane, _, answer) = &mut self.renamed else {
            return false;
        };
        let (pane, ended) = (*pane, answer.take());
        let Some(ended) = ended else {
            return false;
        };
        self.renamed = Renamed::No;
        // A pane with a program says it itself.
        if let Ended::Refused(refused) = ended
            && self.focus() == Some(pane)
            && self.asks()
        {
            self.complain(&clean(&refused.why), self.typed_at);
        }
        true
    }

    /// The field goes with its pane, and it keeps its text when a click elsewhere took the keys from it.
    pub fn keep_naming(&mut self) -> bool {
        let Hears::Name(naming) = &self.hears else {
            return false;
        };
        let is_there = self.shown_pane(naming.pane).is_some();
        if is_there && naming.typed.focused {
            return false;
        }
        match is_there {
            true => self.hear(Hears::Leader(Leader::Off)),
            false => self.hears = Hears::Leader(Leader::Off),
        }
        true
    }
}
