//! A pane where something runs, as the window shows it: a terminal or an editor. Both have a connection that
//! can end and come back, and say in the same words what is wrong with it.

use std::borrow::Cow;
use std::cell::Ref;

use kea_client::{PaneId, ProgramId};

use crate::choice::UNREAD;
use crate::editor::Editor;
use crate::editor::talk::Said;
use crate::footer::Says;
use crate::links::Hand;
use crate::machine::On;
use crate::order::Did;
use crate::pane::Contact;
use crate::shortcuts::InList;
use crate::terminal::Terminal;
use crate::theme::Theme;

/// The pane says that it waits only after this time, in seconds. Mostly it is over before.
const SLOW: f64 = 0.3;

pub struct Running {
    pub id: On<PaneId>,
    /// An empty pane can get one after another. For an editor it is its Neovim.
    pub program: ProgramId,
    pub what: What,
    contact: Contact,
    waits: Waits,
    /// Since when, on the clock of the window.
    since: f64,
    /// It has been waiting for [`SLOW`].
    is_slow: bool,
    /// When a key last came here, or the keys themselves, or its program ended. Only for [`Running::starts_shell`].
    touched: f64,
}

pub enum What {
    Terminal(Box<Terminal>),
    Editor(Box<Editor>),
}

/// For what the pane waits.
#[derive(Clone, Copy, PartialEq)]
enum Waits {
    Nothing,
    /// The first screen.
    Screen,
    /// The end of its programs.
    End,
    /// Neovim gives the keys to something that this pane does not have. This can be over at once, when
    /// the keys only go from one pane to another.
    Elsewhere,
}

impl Running {
    pub fn new(id: On<PaneId>, program: ProgramId, what: What, now: f64) -> Running {
        Running {
            id,
            program,
            what,
            contact: Contact::Connecting,
            waits: Waits::Screen,
            since: now,
            is_slow: false,
            touched: now,
        }
    }

    /// Something happened here at which nobody could look yet.
    pub fn touch(&mut self, now: f64) {
        self.touched = now;
    }

    /// Whether this starts a shell in the place of the program that ended: Enter, after a pause. One without it was
    /// meant for the program, or for the pane before.
    pub fn starts_shell(&mut self, did: &Did, now: f64) -> bool {
        let before = std::mem::replace(&mut self.touched, now);
        matches!(did, Did::Key(kea_term::Key::ENTER)) && now >= before + UNREAD
    }

    /// Takes what is new, and says if there was something.
    pub fn take(&mut self, theme: &Theme, now: f64) -> bool {
        let new = match &mut self.what {
            What::Terminal(terminal) => terminal.take(),
            What::Editor(editor) => editor.take(theme, now),
        };
        let is_new = new.is_some();
        if let Some((contact, trouble)) = new {
            if contact != self.contact {
                self.touched = now;
            }
            self.contact = contact;
            if let Some(why) = trouble {
                self.said().tell(&why, now);
            }
        }
        is_new
    }

    /// The notes, and what went wrong.
    pub fn says_now(&self) -> Ref<'_, Said> {
        match &self.what {
            What::Terminal(terminal) => terminal.said.borrow(),
            What::Editor(editor) => editor.said.borrow(),
        }
    }

    pub fn said(&mut self) -> &mut Said {
        match &mut self.what {
            What::Terminal(terminal) => terminal.said.get_mut(),
            What::Editor(editor) => editor.said.get_mut(),
        }
    }

    /// The look is another one.
    pub fn renew(&mut self, theme: &Theme) {
        match &mut self.what {
            What::Terminal(terminal) => terminal.renew(theme),
            What::Editor(editor) => editor.renew(),
        }
    }

    /// Whether what it says beside its picture changed, and when that changes next.
    pub fn wait(&mut self, is_ending: bool, has_hints: bool, now: f64) -> (bool, Option<f64>) {
        let waits = match (&self.contact, &self.what) {
            _ if is_ending => Waits::End,
            (Contact::Connecting, _) => Waits::Screen,
            (Contact::Showing, What::Editor(editor)) if editor.is_elsewhere() => Waits::Elsewhere,
            (Contact::Showing | Contact::Lost(_) | Contact::Over(_) | Contact::Gone(_), _) => {
                Waits::Nothing
            }
        };
        if waits != self.waits {
            (self.waits, self.since) = (waits, now);
        }
        let due = self.since + SLOW;
        let is_slow = waits != Waits::Nothing && now >= due;
        let was_slow = std::mem::replace(&mut self.is_slow, is_slow);
        let next = (waits != Waits::Nothing && !is_slow).then_some(due);
        let (changed, other) = match &mut self.what {
            What::Editor(editor) => editor.look(has_hints, now),
            What::Terminal(terminal) => {
                let step = terminal.look(now);
                let (closed, until) = terminal.said.get_mut().look(has_hints, now);
                let next = step.next.into_iter().chain(until).reduce(f64::min);
                (step.changed || closed, next)
            }
        };
        let next = next.into_iter().chain(other).reduce(f64::min);
        (changed || is_slow != was_slow, next)
    }

    /// What is left of a gesture on the trackpad ends.
    pub fn stop(&mut self) {
        match &mut self.what {
            What::Terminal(terminal) => terminal.stop(),
            What::Editor(editor) => editor.stop(),
        }
    }

    /// How far the text went, in points.
    #[cfg(feature = "timing")]
    pub fn place(&self) -> f64 {
        match &self.what {
            What::Terminal(terminal) => terminal.place(),
            What::Editor(editor) => editor.place(),
        }
    }

    pub fn contact(&self) -> &Contact {
        &self.contact
    }

    pub fn blinks(&mut self) -> bool {
        match &mut self.what {
            What::Terminal(terminal) => terminal.blinks(),
            What::Editor(editor) => editor.blinks(),
        }
    }

    pub fn trouble(&self) -> Box<dyn FnOnce(String) + Send> {
        match &self.what {
            What::Terminal(terminal) => Box::new(terminal.trouble()),
            What::Editor(editor) => Box::new(editor.trouble()),
        }
    }

    /// Sends what somebody typed. `does`: what the key does in a list.
    pub fn send(&mut self, did: Did, does: Option<InList>, now: f64) {
        match &mut self.what {
            What::Terminal(terminal) => terminal.send(did, self.contact == Contact::Showing),
            What::Editor(editor) => editor.send(did, does, now),
        }
    }

    /// Empties what is typed and not sent, see [`Terminal::empty`]. An editor has no prompt: `false`.
    pub fn empty(&mut self, times: usize) -> bool {
        let is_showing = self.contact == Contact::Showing;
        match &mut self.what {
            What::Terminal(terminal) => terminal.empty(times, is_showing),
            What::Editor(_) => return false,
        }
        true
    }

    /// For the right end of the footer: where the cursor is.
    pub fn says(&self) -> Option<Vec<Says>> {
        if self.contact != Contact::Showing {
            return None;
        }
        match &self.what {
            What::Terminal(terminal) => {
                let (row, col) = terminal.cursor()?;
                Some(vec![Says::Words(format!("{row}:{col}"))])
            }
            What::Editor(editor) => editor.says(),
        }
    }

    pub fn links(&mut self) -> &mut Hand {
        match &mut self.what {
            What::Terminal(terminal) => &mut terminal.links,
            What::Editor(editor) => &mut editor.links,
        }
    }

    /// The folder that its program reported ([`kea_term::Screen::folder`]), or nothing.
    pub fn folder(&self) -> &str {
        match &self.what {
            What::Terminal(terminal) => terminal.folder(),
            What::Editor(_) => "",
        }
    }

    /// How the pane is, at its bottom as long as it lasts. `has_keys`: they go to this pane.
    pub fn notice(&self, has_keys: bool) -> Option<Cow<'_, str>> {
        let says = match (&self.contact, self.waits) {
            // Nothing else: how its program ended would only flash before the pane goes.
            (_, Waits::End) => self.is_slow.then_some("Ending what runs here…"),
            (_, Waits::Screen) if self.is_slow => Some("Connecting…"),
            (Contact::Lost(why) | Contact::Over(why), _) => Some(&why[..]),
            (_, Waits::Elsewhere) if self.is_slow && has_keys => {
                Some("What you type goes to a part of Neovim that Kea does not show yet.")
            }
            _ => None,
        };
        says.map(Cow::from)
    }

    #[cfg(feature = "timing")]
    pub fn first(&self) -> Option<String> {
        match &self.what {
            What::Terminal(terminal) => terminal.first(),
            What::Editor(editor) => editor.first(),
        }
    }
}
