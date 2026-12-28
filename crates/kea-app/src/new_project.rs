//! The box "New project": a name, what it is for, its folders, and the agent that starts in it. It makes the project on
//! one machine, the one that the person chose it for.

use kea_client::look::{AGENTS, CLAUDE_MODELS, OWN_DEFAULT, Setting, word};
use kea_client::{Harness, PaneId, Refused, Settings};
use rune::{
    El, Icon, Key, KeyEvent, ScrollSpec, TextEdit, Tx, auto_grow, col, el, icon, row, text,
    text_input,
};
use serde_json::{Map, Value, json};

use crate::agent::PLUS;
use crate::button::{Is, Rank, button};
use crate::draw::{floating, rgb};
use crate::files::FOLDER;
use crate::folders::PickedFor;
use crate::footer::in_home;
use crate::ground;
use crate::layout::{self, EDGE, LINE, OVER, ROW, SIGN, STEP, round};
use crate::leader::Leader;
use crate::link::{Answer, Ended, clean};
use crate::machine::{At, HERE};
use crate::order::To;
use crate::page::{one_of, said};
use crate::sidebar::{on_machine, sign_of_machine};
use crate::theme::Theme;
use crate::window::{CROSS, Hears, Window, bar, cross};

const WIDEST: f32 = 480.0;
/// Around the box.
const AIR: f32 = 16.0;

static CHECK: Icon = Icon::svg(
    "check",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="2" d="m3 8 3.5 3.5L13 5"/></svg>"#,
);

/// Without `--model`.
const SAYS_DEFAULT: &str = "Its own default";

pub struct NewProject {
    pub machine: At,
    pub words: Wrote,
    /// What Enter and Space act on.
    at: Spot,
    sends: Sends,
}

/// What the person wrote. It stays for the next time when the box goes away by Escape.
pub struct Wrote {
    name: TextEdit,
    goal: TextEdit,
    folders: Vec<String>,
    /// Only on its computer. Else it is in the Cloudflare account of the person.
    local: bool,
    /// `None`: the empty pane, which asks what goes in it.
    agent: Option<Harness>,
    /// One of [`CLAUDE_MODELS`].
    claude_model: &'static str,
    /// Pi has models of many providers, so one writes it. Empty: its own default.
    pi_model: TextEdit,
}

impl Wrote {
    /// Nothing, with the last choice of the agent and its model. A word that is not known, such as a model that is
    /// gone, is the default.
    fn new(settings: &Settings) -> Wrote {
        let last = &settings.new_project;
        let agent = AGENTS.iter().find(|word| **word == last.agent);
        let model = CLAUDE_MODELS
            .iter()
            .find(|word| **word == last.claude_model);
        let pi_model = Some(&last.pi_model[..]).filter(|model| *model != OWN_DEFAULT);
        Wrote {
            name: TextEdit::default(),
            goal: TextEdit::default(),
            folders: Vec::new(),
            local: false,
            agent: Harness::from_word(agent.unwrap_or(&AGENTS[0])),
            claude_model: model.unwrap_or(&OWN_DEFAULT),
            pi_model: TextEdit::new(pi_model.unwrap_or_default()),
        }
    }

    /// The model for this agent. `None`: its own default.
    fn model(&self, agent: Harness) -> Option<&str> {
        let model = match agent {
            Harness::Claude => self.claude_model,
            Harness::Pi => self.pi_model.text.trim(),
        };
        Some(model).filter(|model| !model.is_empty() && *model != OWN_DEFAULT)
    }

    /// The settings with this choice. The other agent keeps its model.
    fn choice(&self) -> Vec<(&'static str, String)> {
        let agent = self.agent.map_or("none", Harness::word);
        let model = self.agent.map(|agent| {
            let name = match agent {
                Harness::Claude => "new_project.claude_model",
                Harness::Pi => "new_project.pi_model",
            };
            (name, self.model(agent).unwrap_or(OWN_DEFAULT).to_owned())
        });
        let agent = ("new_project.agent", agent.to_owned());
        std::iter::once(agent).chain(model).collect()
    }
}

/// In the order of Tab.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Spot {
    Name,
    Goal,
    /// The cross of this folder.
    Folder(usize),
    Add,
    Local,
    Agent,
    /// Not there without an agent.
    Model,
    Cancel,
    Create,
}

/// `No` becomes `Making` with "Create project". That ends the box, or becomes `Failed`, which can be tried again.
enum Sends {
    No,
    Making(Answer),
    Failed(Wrong, String),
}

/// Beside what the error stands.
#[derive(Clone, Copy, PartialEq)]
enum Wrong {
    Name,
    Folders,
    Agent,
    Other,
}

impl NewProject {
    pub fn new(machine: At, words: Wrote) -> NewProject {
        NewProject {
            machine,
            words,
            at: Spot::Name,
            sends: Sends::No,
        }
    }

    /// `None`: nothing was written.
    pub fn keep(self) -> Option<(At, Wrote)> {
        let words = self.words;
        let is_empty = words.name.text.trim().is_empty()
            && words.goal.text.trim().is_empty()
            && words.folders.is_empty();
        (!is_empty).then_some((self.machine, words))
    }

    pub fn add(&mut self, folder: String) {
        if !self.words.folders.contains(&folder) {
            self.words.folders.push(folder);
        }
        self.sends = Sends::No;
        self.at = Spot::Add;
    }

    fn spots(&self) -> Vec<Spot> {
        let mut all = vec![Spot::Name, Spot::Goal];
        all.extend((0..self.words.folders.len()).map(Spot::Folder));
        all.extend([Spot::Add, Spot::Local, Spot::Agent]);
        all.extend(self.words.agent.map(|_| Spot::Model));
        all.extend([Spot::Cancel, Spot::Create]);
        all
    }

    fn step(&mut self, back: bool) {
        let all = self.spots();
        let now = all.iter().position(|spot| *spot == self.at).unwrap_or(0);
        let by = if back { all.len() - 1 } else { 1 };
        self.at = all[(now + by) % all.len()];
    }

    /// Whether the keys write a text there.
    fn is_field(&self, spot: Spot) -> bool {
        match spot {
            Spot::Name | Spot::Goal => true,
            Spot::Model => self.words.agent == Some(Harness::Pi),
            Spot::Folder(_)
            | Spot::Add
            | Spot::Local
            | Spot::Agent
            | Spot::Cancel
            | Spot::Create => false,
        }
    }

    pub fn view(&self, (w, h): (f32, f32), s: &Window) -> El {
        let theme = &s.theme.on(&s.theme.grounds.floats);
        let width = WIDEST.min(w - 2.0 * AIR).max(200.0).floor();
        let name = &s.machines[self.machine.0].name;
        // With one machine, its name tells nothing.
        let machine = (s.machines.len() > 1).then_some(name);
        let wrong = |place: Wrong| match &self.sends {
            Sends::Failed(at, why) if *at == place => Some(alert(why, theme)),
            _ => None,
        };
        let quiet = |says: &str| {
            text(says.to_owned())
                .font(theme.font)
                .color(rgb(theme.quiet))
        };
        let part = || col().w_full().gap(6.0);
        let boxed = |field: El, is_at: bool| {
            let line = if is_at {
                rgb(theme.active)
            } else {
                ground::hair(theme)
            };
            el().w_full()
                .px(EDGE - LINE)
                .py(6.0)
                .radius(round::CONTROL)
                .fill(rgb(theme.surface))
                .border(crate::layout::HAIR, line)
                .child(field)
        };
        let input = |key: &str, edit: &TextEdit| {
            text_input(edit, theme.font)
                .key(key.to_owned())
                .w_full()
                .color(rgb(theme.ink))
                .caret_color(rgb(theme.ink))
                .caret_blink(false)
                .selection_color(rgb(theme.selection))
                .no_focus_ring()
        };
        let name = input("new-name", &self.words.name)
            .label("Name")
            .single_line()
            .max_len(200)
            .on_edit_opt(|s: &mut Window| s.new_words().map(|words| &mut words.name))
            .on_press(|s: &mut Window| s.go_to(Spot::Name));
        let goal = input("new-goal", &self.words.goal)
            .label("What do you want to work on?")
            .on_edit_opt(|s: &mut Window| s.new_words().map(|words| &mut words.goal))
            .on_press(|s: &mut Window| s.go_to(Spot::Goal))
            // With Ctrl or Cmd, Enter creates.
            .return_inserts_newline(true)
            .on_submit(|s: &mut Window, tx: &mut Tx| s.act_in_new(Spot::Create, tx));
        let goal = auto_grow(goal, 3, 8);

        // The rows share a frame, with a line below each but the last.
        let line = |key: String| {
            row()
                .key(key)
                .w_full()
                .h(ROW)
                .pl(EDGE - LINE - OVER)
                .gap(STEP - OVER)
                .items_center()
        };
        let sign = |sign: El| el().size(SIGN + 2.0 * OVER, ROW).center().child(sign);
        let home = s.home_of(self.machine);
        let rows = self.words.folders.iter().enumerate().map(|(at, folder)| {
            let is_at = self.at == Spot::Folder(at);
            let takes_out = el()
                .key("cross")
                .role("button")
                .label(format!("Take {} out", clean(folder)))
                .size(layout::SMALL_BUTTON, layout::SMALL_BUTTON)
                .center()
                .cursor(rune::Cursor::Pointer)
                .radius(round::PART)
                .hover_fill(ground::hover(theme))
                .on_press(move |s: &mut Window, tx: &mut Tx| s.act_in_new(Spot::Folder(at), tx))
                .child(icon(&CROSS, layout::icon::SMALL).color(rgb(if is_at {
                    theme.ink
                } else {
                    theme.quiet
                })));
            let takes_out = match is_at {
                true => takes_out.border(LINE, rgb(theme.active)),
                false => takes_out,
            };
            // The names of two folders are at the end of their paths.
            let path = text(clean(&in_home(folder, home.as_deref())))
                .font(theme.font)
                .color(rgb(theme.ink));
            line(format!("folder-{at}"))
                .pr(EDGE - LINE - 5.0)
                .border_sides([0.0, 0.0, crate::layout::HAIR, 0.0], ground::hair(theme))
                .child(sign(icon(&FOLDER, SIGN)))
                .child(path.grow(1.0).min_w(0.0).truncate_head())
                .children(
                    machine.map(|name| on_machine(sign_of_machine(self.machine), name, theme)),
                )
                .child(takes_out)
        });
        // Only this machine has the folders that one drags from its desktop.
        let says = match self.machine == HERE {
            true => "Add a folder, or drop it here",
            false => "Add a folder",
        };
        let is_at = self.at == Spot::Add;
        let add = line("add".to_owned())
            .role("button")
            .label(says)
            .pr(EDGE - LINE)
            .cursor(rune::Cursor::Pointer)
            .radius(round::CONTROL)
            .hover_fill(ground::hover(theme))
            .on_press(|s: &mut Window, tx: &mut Tx| s.act_in_new(Spot::Add, tx))
            .child(sign(icon(&PLUS, SIGN).color(rgb(theme.quiet))))
            .child(quiet(says).truncate());
        let add = if is_at {
            add.fill(ground::chosen(theme))
        } else {
            add
        };
        let folders = col()
            .w_full()
            .radius(round::CONTROL)
            .fill(rgb(theme.surface))
            .padding(LINE)
            .border(crate::layout::HAIR, ground::hair(theme))
            .children(rows)
            .child(add);
        let edge = |spot: Spot| {
            if self.at == spot {
                theme.active
            } else {
                theme.line
            }
        };
        let agents = AGENTS
            .iter()
            .map(|word| (Harness::from_word(word), said(word)));
        let agent = one_of(
            agents,
            self.words.agent,
            edge(Spot::Agent),
            theme,
            |s, agent, tx| s.choose_in_new(Spot::Agent, |words| words.agent = agent, tx),
        );
        let model = self.words.agent.map(|agent| match agent {
            Harness::Claude => {
                let models = CLAUDE_MODELS.iter().map(|model| match *model {
                    OWN_DEFAULT => (OWN_DEFAULT, SAYS_DEFAULT.to_owned()),
                    model => (model, said(model)),
                });
                let now = self.words.claude_model;
                one_of(models, now, edge(Spot::Model), theme, |s, model, tx| {
                    s.choose_in_new(Spot::Model, |words| words.claude_model = model, tx)
                })
                .min_w(0.0)
                .shrink()
            }
            Harness::Pi => {
                let field = input("new-model", &self.words.pi_model)
                    .label("Model")
                    .placeholder(format!("{SAYS_DEFAULT}, or provider/id"), rgb(theme.quiet))
                    .single_line()
                    .max_len(200)
                    .on_edit_opt(|s: &mut Window| s.new_words().map(|words| &mut words.pi_model))
                    .on_press(|s: &mut Window| s.go_to(Spot::Model));
                boxed(field, self.at == Spot::Model)
            }
        });
        let tick = el()
            .size(SIGN, SIGN)
            .center()
            .radius(round::TICK)
            .border(LINE, rgb(theme.quiet))
            .children(self.words.local.then(|| icon(&CHECK, SIGN - 4.0)));
        let local = row()
            .key("local")
            .role("checkbox")
            .label("Local")
            .checked(self.words.local)
            .w_full()
            .py(6.0)
            .px(EDGE - LINE)
            .gap(STEP)
            .items_center()
            .radius(round::CONTROL)
            .border(
                crate::layout::HAIR,
                match self.at == Spot::Local {
                    true => rgb(theme.active),
                    false => ground::hair(theme),
                },
            )
            .cursor(rune::Cursor::Pointer)
            .hover_fill(ground::hover(theme))
            .on_press(|s: &mut Window, tx: &mut Tx| s.act_in_new(Spot::Local, tx))
            .child(tick)
            .child(text("Local").font(theme.font).color(rgb(theme.ink)))
            .child(quiet("Only on this computer").truncate());
        // The server gives the folder its name, and another number when that is taken.
        let folder = match self.machine == HERE {
            true => format!(" in {}", clean(&s.settings.now.project_folder)),
            false => String::new(),
        };
        let on = machine.map_or(String::new(), |name| format!(" on {name}"));
        let place = format!("Goal, decisions, and notes go to a new folder{folder}{on}.");
        let making = matches!(self.sends, Sends::Making(_));
        let cancel = button("Cancel", Rank::Other, self.chosen(Spot::Cancel), theme)
            .on_press(|s: &mut Window, tx: &mut Tx| s.act_in_new(Spot::Cancel, tx));
        let says = if making {
            "Creating…"
        } else {
            "Create project"
        };
        let create = button(says, Rank::Main, self.chosen(Spot::Create), theme)
            .key("create")
            .on_press(|s: &mut Window, tx: &mut Tx| s.act_in_new(Spot::Create, tx));

        let title = text("New project").font(theme.medium).color(rgb(theme.ink));
        // As Escape: what was written stays.
        let close = cross("Close".to_owned(), true, theme).on_press(|s: &mut Window| s.leave_new());
        let head = bar((0.0, 0.0)).pl(EDGE).child(title.grow(1.0)).child(close);
        let body = col()
            .w_full()
            .px(EDGE)
            .pt(EDGE)
            .gap(EDGE)
            .child(
                part()
                    .child(quiet("Name"))
                    .child(boxed(name, self.at == Spot::Name))
                    .children(wrong(Wrong::Name)),
            )
            .child(
                part()
                    .child(quiet("What do you want to work on? (optional)"))
                    .child(boxed(goal, self.at == Spot::Goal)),
            )
            .child(
                part()
                    .child(quiet("Folders (optional)"))
                    .child(folders)
                    .children(wrong(Wrong::Folders)),
            )
            .child(quiet(&place).wrap().w(width - 2.0 * EDGE))
            .child(local)
            .child(
                part()
                    .key("agent")
                    .child(quiet("Agent"))
                    .child(row().child(agent))
                    .children(wrong(Wrong::Agent)),
            )
            .children(model.map(|model| {
                part()
                    .key("model")
                    .child(quiet("Model"))
                    .child(row().w_full().child(model))
            }));
        let foot = col()
            .w_full()
            .padding(EDGE)
            .gap(EDGE)
            .children(wrong(Wrong::Other))
            .child(
                row()
                    .w_full()
                    .gap(STEP)
                    .justify_end()
                    .child(cancel)
                    .child(create),
            );
        let card = col()
            .key("new-project")
            .role("dialog")
            .label("New project")
            .w(width + 2.0 * LINE)
            .max_h((h - 2.0 * AIR).max(100.0))
            .padding(LINE)
            .on_press(|_: &mut Window| {})
            .on_drop_files(|s: &mut Window, paths, _| s.drop_in_new(paths));
        // In a low window, the parts scroll, and the title and the buttons stay.
        let body = col()
            .w_full()
            .shrink()
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(body);
        // All under it waits, and a click there puts the box away.
        el().absolute(0.0, 0.0)
            .size(w, h)
            .center()
            .fill(ground::behind(theme))
            .on_press(|s: &mut Window| s.leave_new())
            .child(floating(card, theme).child(head).child(body).child(foot))
    }

    fn chosen(&self, spot: Spot) -> Is {
        match self.at == spot {
            true => Is::Chosen,
            false => Is::Ready,
        }
    }
}

fn alert(why: &str, theme: &Theme) -> El {
    let says = text(why.to_owned())
        .font(theme.font)
        .color(rgb(theme.failed));
    el().w_full().role("alert").child(says.wrap().w_full())
}

/// What the server refused, and beside what it stands.
fn refused(refused: &Refused, machine: Option<&str>) -> (Wrong, String) {
    use kea_client::{Cause, Reason};
    let at = match (refused.reason, refused.cause) {
        (_, Some(Cause::NotFound)) => Wrong::Folders,
        (Reason::NameTaken, _) => Wrong::Name,
        (Reason::InvalidParams, _) if refused.why.starts_with("`model`") => Wrong::Agent,
        (Reason::InvalidParams, _) if refused.why.contains("name") => Wrong::Name,
        _ => Wrong::Other,
    };
    (at, crate::folders::why(refused, machine))
}

impl Window {
    /// Opens the box, with what was written the last time.
    pub fn new_project(&mut self, machine: At, tx: &mut Tx) {
        let kept = self.draft_of_project.take().map(|(at, mut words)| {
            // The folders are of the other machine.
            if at != machine {
                words.folders.clear();
            }
            words
        });
        self.composed.clear();
        self.hear(Hears::NewProject(Box::new(NewProject::new(
            machine,
            kept.unwrap_or_else(|| Wrote::new(&self.settings.now)),
        ))));
        self.go_to(Spot::Name);
        self.focus_new(tx);
    }

    /// The box again, after the person chose a folder or did not.
    pub fn back_to_new(&mut self, dialog: NewProject, tx: &mut Tx) {
        self.hear(Hears::NewProject(Box::new(dialog)));
        self.focus_new(tx);
    }

    fn new_dialog(&mut self) -> Option<&mut NewProject> {
        match &mut self.hears {
            Hears::NewProject(dialog) => Some(dialog),
            _ => None,
        }
    }

    /// Not while the server makes it: the words are on their way.
    fn new_words(&mut self) -> Option<&mut Wrote> {
        let dialog = self.new_dialog()?;
        let is_sent = matches!(dialog.sends, Sends::Making(_));
        (!is_sent).then_some(&mut dialog.words)
    }

    fn go_to(&mut self, spot: Spot) {
        if let Some(dialog) = self.new_dialog() {
            dialog.at = spot;
            dialog.words.name.focused = spot == Spot::Name;
            dialog.words.goal.focused = spot == Spot::Goal;
            dialog.words.pi_model.focused = spot == Spot::Model;
        }
    }

    fn focus_new(&mut self, tx: &mut Tx) {
        let Some(dialog) = self.new_dialog() else {
            return;
        };
        let (at, is_field) = (dialog.at, dialog.is_field(dialog.at));
        self.go_to(at);
        match at {
            Spot::Name => tx.focus("new-name", false),
            Spot::Goal => tx.focus("new-goal", false),
            Spot::Model if is_field => tx.focus("new-model", false),
            // Else a field would still get what one types.
            _ => tx.blur(),
        }
        match at {
            Spot::Name => tx.scroll_into_view("new-name"),
            Spot::Goal => tx.scroll_into_view("new-goal"),
            Spot::Folder(at) => tx.scroll_into_view(format!("folder-{at}")),
            Spot::Add => tx.scroll_into_view("add"),
            Spot::Local => tx.scroll_into_view("local"),
            Spot::Agent => tx.scroll_into_view("agent"),
            Spot::Model => tx.scroll_into_view("model"),
            Spot::Cancel | Spot::Create => {}
        }
    }

    /// Escape and a click beside it. What was written stays. A project that the server still makes simply appears.
    pub fn leave_new(&mut self) {
        self.hear(Hears::Leader(Leader::Ended));
    }

    pub fn keep_project(&mut self, dialog: NewProject) {
        self.draft_of_project = dialog.keep();
    }

    /// A key while the box has them. `true`: it is not for a field.
    pub fn key_in_new(&mut self, event: &KeyEvent, is_repeat: bool, tx: &mut Tx) -> bool {
        let Some(dialog) = self.new_dialog() else {
            return false;
        };
        let at = dialog.at;
        let is_field = dialog.is_field(at);
        match &event.key {
            Key::Tab => {
                dialog.step(event.mods.shift);
                self.focus_new(tx);
            }
            Key::Escape => self.leave_new(),
            // A value is chosen already, so Enter goes on with it.
            Key::Enter
                if matches!(at, Spot::Name | Spot::Local | Spot::Agent | Spot::Model)
                    && !is_repeat =>
            {
                self.act_in_new(Spot::Create, tx)
            }
            Key::Left if !is_field => self.turn_in_new(at, -1, tx),
            Key::Right if !is_field => self.turn_in_new(at, 1, tx),
            Key::Enter if !is_field && !is_repeat => self.act_in_new(at, tx),
            Key::Text(text) if text == " " && !is_field && !is_repeat => self.act_in_new(at, tx),
            // Also what pastes and copies in a field.
            _ => return !is_field,
        }
        true
    }

    /// The person chose a value there.
    fn choose_in_new(&mut self, spot: Spot, choose: impl FnOnce(&mut Wrote), tx: &mut Tx) {
        let Some(words) = self.new_words() else {
            return;
        };
        choose(words);
        if let Some(dialog) = self.new_dialog() {
            dialog.sends = Sends::No;
        }
        self.go_to(spot);
        self.focus_new(tx);
    }

    /// One value further, as in the settings: it stops at the ends.
    fn turn_in_new(&mut self, spot: Spot, by: isize, tx: &mut Tx) {
        fn beside<T: PartialEq + Copy>(all: &[T], now: T, by: isize) -> T {
            let at = all.iter().position(|one| *one == now).unwrap_or(0);
            all[at.saturating_add_signed(by).min(all.len() - 1)]
        }
        match spot {
            Spot::Agent => {
                let all: Vec<_> = AGENTS.iter().map(|word| Harness::from_word(word)).collect();
                let turn = |words: &mut Wrote| words.agent = beside(&all, words.agent, by);
                self.choose_in_new(spot, turn, tx);
            }
            Spot::Model => {
                let turn = |words: &mut Wrote| {
                    words.claude_model = beside(CLAUDE_MODELS, words.claude_model, by);
                };
                self.choose_in_new(spot, turn, tx);
            }
            _ => {}
        }
    }

    /// Whether the server of this machine can start an agent in a new project. `true` too while it did not say its
    /// commands yet: an older one refuses then.
    fn starts_agents(&self, machine: At) -> bool {
        self.takes(machine, "project.new", "agent")
    }

    /// A click, or Enter on the spot.
    fn act_in_new(&mut self, spot: Spot, tx: &mut Tx) {
        let Some(dialog) = self.new_dialog() else {
            return;
        };
        if matches!(dialog.sends, Sends::Making(_)) && spot != Spot::Cancel {
            return;
        }
        let machine = dialog.machine;
        match spot {
            Spot::Name | Spot::Goal | Spot::Agent | Spot::Model => {}
            Spot::Local => {
                self.choose_in_new(spot, |words| words.local = !words.local, tx);
            }
            Spot::Folder(at) => {
                if at < dialog.words.folders.len() {
                    dialog.words.folders.remove(at);
                    dialog.sends = Sends::No;
                    dialog.at = Spot::Add;
                    self.focus_new(tx);
                }
            }
            Spot::Add => {
                let dialog = match std::mem::replace(&mut self.hears, Hears::Leader(Leader::Ended))
                {
                    Hears::NewProject(dialog) => dialog,
                    other => return self.hears = other,
                };
                self.find_folder(machine, PickedFor::Add(dialog), tx);
            }
            // The person says that it can go.
            Spot::Cancel => self.hears = Hears::Leader(Leader::Ended),
            Spot::Create => self.create(tx),
        }
    }

    fn create(&mut self, tx: &mut Tx) {
        let Some(dialog) = self.new_dialog() else {
            return;
        };
        let machine = dialog.machine;
        let name = dialog.words.name.text.trim().to_owned();
        if name.is_empty() {
            dialog.sends = Sends::Failed(Wrong::Name, "A project needs a name.".to_owned());
            dialog.at = Spot::Name;
            return self.focus_new(tx);
        }
        let is_agent = dialog.words.agent.is_some();
        if is_agent && !self.starts_agents(machine) {
            let on = &self.machines[machine.0].name;
            let why = format!(
                "The Kea on {on} needs an update to start an agent. With \"None\", it makes the project."
            );
            if let Some(dialog) = self.new_dialog() {
                dialog.sends = Sends::Failed(Wrong::Agent, why);
                dialog.at = Spot::Agent;
            }
            return self.focus_new(tx);
        }
        let Some(dialog) = self.new_dialog() else {
            return;
        };
        let words = &dialog.words;
        let (goal, folders) = (words.goal.text.trim(), &words.folders);
        let model = words.agent.and_then(|agent| words.model(agent));
        // An older Kea knows only the name.
        let args = [
            ("name", Some(json!(name))),
            ("goal", (!goal.is_empty()).then(|| json!(goal))),
            ("folder", (!folders.is_empty()).then(|| json!(folders))),
            ("local", words.local.then_some(json!(true))),
            ("agent", words.agent.map(|agent| json!(agent.word()))),
            ("model", model.map(|model| json!(model))),
        ];
        let args = args.into_iter();
        let args = args.filter_map(|(name, value)| Some((name.to_owned(), value?)));
        let args = Map::from_iter(args);
        let answer = self.call("project.new", machine, None, args);
        let lost = || Sends::Failed(Wrong::Other, "Not connected.".to_owned());
        if let Some(dialog) = self.new_dialog() {
            dialog.sends = answer.map_or_else(lost, Sends::Making);
        }
    }

    /// What came for the project. Gives whether there is something new to draw.
    pub fn take_new_project(&mut self, tx: &mut Tx) -> bool {
        let Some(dialog) = self.new_dialog() else {
            return false;
        };
        let machine = dialog.machine;
        let ended = match &mut dialog.sends {
            Sends::Making(answer) => answer.take(),
            Sends::No | Sends::Failed(..) => None,
        };
        match ended {
            None => return false,
            Some(Ended::Did(result)) => {
                let (agent, choice) = (dialog.words.agent, dialog.words.choice());
                self.hears = Hears::Leader(Leader::Ended);
                self.remember(choice);
                if let Some(agent) = agent {
                    self.go_to_agent(agent, machine, &result, tx);
                    return true;
                }
                // A tab with an empty pane, which asks what goes in it.
                let project = result.get("project").cloned().unwrap_or_default();
                let args = [("project", project), ("app", json!("empty"))];
                let args = args.map(|(name, value): (&str, Value)| (name.to_owned(), value));
                let answer = self.call("tab.new", machine, None, Map::from_iter(args));
                self.wait(To::NewTab, machine, answer, tx);
            }
            Some(Ended::Refused(why)) => {
                let name = &self.machines[machine.0].name;
                let name = (self.machines.len() > 1).then_some(&name[..]);
                let (at, why) = refused(&why, name);
                if let Some(dialog) = self.new_dialog() {
                    dialog.sends = Sends::Failed(at, why);
                    // The next key repairs it.
                    dialog.at = match at {
                        Wrong::Name => Spot::Name,
                        Wrong::Folders => Spot::Add,
                        Wrong::Agent => Spot::Model,
                        Wrong::Other => dialog.at,
                    };
                    self.focus_new(tx);
                }
            }
            Some(Ended::Lost) => {
                let why = "The connection broke. Look in the sidebar before you try again.";
                dialog.sends = Sends::Failed(Wrong::Other, why.to_owned());
            }
        }
        true
    }

    /// The next box begins with this, also after a restart. Only what is new goes into the file.
    fn remember(&mut self, choice: Vec<(&'static str, String)>) {
        for (name, new) in choice {
            let setting = Setting::named(name).expect("it is in the list of the settings");
            if word(&setting.of(&self.settings.now)) == new {
                continue;
            }
            // A file that cannot be written, or has a fault, is no trouble for the project. This window knows it.
            let _ = self.write_setting(setting, &new);
            let _ = self.settings.now.change(setting, &new);
        }
    }

    /// The project is there, with a tab for the agent. When that did not start, its pane is empty and says why, as
    /// after a choice from its list.
    fn go_to_agent(
        &mut self,
        agent: Harness,
        machine: At,
        result: &Map<String, Value>,
        tx: &mut Tx,
    ) {
        self.arrive(To::NewTab.goes(machine, result), Vec::new(), tx);
        let word = |name| result.get(name).and_then(Value::as_str);
        let Some(failed) = word("agent_failed") else {
            return;
        };
        let on = match machine == HERE {
            true => "this machine",
            false => &self.machines[machine.0].name,
        };
        let why = match failed {
            "missing" => format!("'{}' was not found on {on}.", agent.word()),
            _ => {
                let why = clean(word("why").unwrap_or_default());
                format!("{} did not start: {why}", said(agent.word()))
            }
        };
        match result.get("pane").and_then(Value::as_u64) {
            Some(pane) if self.focus() == Some(machine.on(PaneId(pane))) => {
                self.did_not_start(machine.on(PaneId(pane)), false, why, Vec::new(), tx)
            }
            _ => self.complain(&why, tx.clock()),
        }
    }

    /// Folders that somebody dragged onto the box.
    fn drop_in_new(&mut self, paths: &[std::path::PathBuf]) {
        let Some(dialog) = self.new_dialog() else {
            return;
        };
        if matches!(dialog.sends, Sends::Making(_)) {
            return;
        }
        if dialog.machine != HERE {
            let why =
                "What you drop is on this machine, and the project is not. Use \"Add a folder\".";
            dialog.sends = Sends::Failed(Wrong::Folders, why.to_owned());
            return;
        }
        let mut wrong = None;
        for path in paths {
            let folder = path.to_str().filter(|_| path.is_dir());
            match folder {
                Some(folder) => dialog.add(folder.to_owned()),
                None => wrong = Some(format!("{} is not a folder.", path.display())),
            }
        }
        // After all: a folder that is fine takes the last error away.
        if let Some(why) = wrong {
            dialog.sends = Sends::Failed(Wrong::Folders, clean(&why));
        }
    }
}
