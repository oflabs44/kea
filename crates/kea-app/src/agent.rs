//! How Kea shows a program that says what it does: its name, its sign, and its state. The titles of the
//! panes and the sidebar both take it from here.

use std::f32::consts::TAU;
use std::path::Path;

use kea_client::{Content, Editor, Need, Pane, ProgramStatus, Reported, Terminal};
use kea_nvim::talk::Level;
use kea_term::Rgb;
use rune::{El, Icon, LineCap, Shape, canvas, el, icon};

use crate::draw::rgb;
use crate::editor::talk;
use crate::files::File;
use crate::footer;
use crate::ground;
use crate::layout;
use crate::logos;
use crate::shortcuts::Runs;
use crate::theme::Theme;

/// Kea's own signs. An agent has the first one, unless we may show its
/// own logo (see `NOTICE.md`), or the person has a file with one.
pub static AGENT: Icon = Icon::svg(
    "agent",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m8 2 6 6-6 6-6-6zM6 8h4"/></svg>"#,
);
static TERMINAL: Icon = Icon::svg(
    "terminal",
    r#"<svg viewBox="0 0 16 16"><path fill="currentColor" fill-rule="evenodd" d="M1 2h14v9.5L12.5 14H1zM3.6 5.1 6.5 8 3.6 10.9l1.1 1.1 4-4-4-4zM8.75 10.4V12h3.75v-1.6z"/></svg>"#,
);
static VIEW: Icon = Icon::svg(
    "view",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.75 2.75h12.5v10.5H1.75zM1.75 6h12.5M4.5 9.75h7"/></svg>"#,
);
static PANES: Icon = Icon::svg(
    "panes",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.75 2.75h12.5v10.5H1.75zM8 2.75v10.5"/></svg>"#,
);
/// For a file that nobody chose yet. One that is open has the sign of its kind.
static PAGE: Icon = Icon::svg(
    "page",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M3 1.75h6.5L13 5.25v9H3zM9.25 2v3.5h3.5"/></svg>"#,
);

/// The file of Pi's press kit, unchanged: the one for a dark surface and the one for a light are the same. Its colours
/// belong to the logo and to no role of a theme. No light, dot, or other colour on it, and never paler: its rules forbid
/// that (see `NOTICE.md`).
static PI: Icon = Icon::svg("pi", include_str!("../logos/pi-logo-on-dark.svg"));

/// As a person knows it. `app`: as it calls itself.
pub fn name(app: &str) -> &str {
    match app {
        "claude-code" => "Claude",
        "pi" => "Pi",
        other => other,
    }
}

/// The name of a pane, or else of what is in it.
pub fn title(pane: &Pane, agent: Option<&Reported>) -> String {
    match &pane.name {
        Some(name) => name.as_str().to_owned(),
        None => runs(&pane.content, agent),
    }
}

/// The name of what is in a pane: of its agent, or else of its program.
pub fn runs(content: &Content, agent: Option<&Reported>) -> String {
    if let Some(app) = agent.and_then(|agent| agent.app.as_deref()) {
        return name(app).to_owned();
    }
    match content {
        Content::Terminal(Terminal { command, .. }) => {
            let path = std::ffi::OsString::from(command.clone());
            let name = std::path::Path::new(&path).file_name().unwrap_or(&path);
            name.to_string_lossy().into_owned()
        }
        Content::Empty => crate::choice::NAME.to_owned(),
        Content::Editor(editor) => file(editor),
        Content::View(view) => view.plugin.clone(),
        Content::Unknown(_) => "This needs a newer Kea".to_owned(),
    }
}

/// The folder that an editor shows as a list of its files, in short.
pub fn folder(content: &Content, home: Option<&Path>) -> Option<String> {
    let Content::Editor(editor) = content else {
        return None;
    };
    let path = std::ffi::OsString::from(editor.file.clone());
    let folder = path.to_str()?.strip_suffix('/')?;
    folder
        .starts_with('/')
        .then(|| footer::in_home(folder, home))
}

fn sign(editor: &Editor) -> File {
    File::at(&std::ffi::OsString::from(editor.file.clone()).to_string_lossy())
}

/// The name of the file, without its folder.
fn file(editor: &Editor) -> String {
    let path = std::ffi::OsString::from(editor.file.clone());
    match std::path::Path::new(&path).file_name() {
        Some(name) if editor.help => format!("Help: {}", name.to_string_lossy()),
        Some(name) => name.to_string_lossy().into_owned(),
        None => "No name".to_owned(),
    }
}

/// In the words of the design.
pub fn word(status: ProgramStatus) -> &'static str {
    match status {
        ProgramStatus::Blocked { kind } => match kind {
            Some(Need::Permission) => "Asks permission",
            Some(Need::Question) => "Has a question",
            Some(Need::Auth) => "Needs a sign-in",
            None => "Needs you",
        },
        ProgramStatus::Error => "Failed",
        ProgramStatus::Working => "Working",
        ProgramStatus::Done => "Done",
        ProgramStatus::Idle => "Idle",
    }
}

pub static PLUS: Icon = Icon::svg(
    "plus",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M8 2.5v11M2.5 8h11"/></svg>"#,
);

/// What a pane or a tab runs, or what a note is. `app`: the agent in it, as it calls itself.
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Sign {
    /// Nothing yet.
    Empty,
    Terminal,
    /// Of a plugin.
    View,
    Agent,
    Pi,
    /// The logo that the person has for this agent, by its number in [`logos`].
    Own(u64),
    Page,
    /// Those of one tab.
    Panes,
    File(File),
    /// That of its card. Only a warning and an error have one, and the others keep the place.
    Note(Level),
}

impl Sign {
    pub fn of(content: &Content, agent: Option<&Reported>) -> Self {
        match agent.and_then(|agent| agent.app.as_deref()) {
            // Also when it asks something: that alone makes no agent of it.
            None => match content {
                Content::Empty => Self::Empty,
                Content::Editor(editor) => Self::File(sign(editor)),
                Content::View(_) => Self::View,
                Content::Terminal(_) | Content::Unknown(_) => Self::Terminal,
            },
            Some(app) => Self::of_agent(app),
        }
    }

    /// `app`: as it calls itself. The file of the person counts first.
    pub fn of_agent(app: &str) -> Self {
        match logos::of(app) {
            Some(logo) => Self::Own(logo),
            None if app == "pi" => Self::Pi,
            None => Self::Agent,
        }
    }

    /// Before it runs, only its command says what it is.
    pub fn opens(runs: &Runs) -> Self {
        let program = match runs {
            Runs::Shell => None,
            Runs::Program(command) => command.first(),
            Runs::File => return Self::Page,
        };
        let name = program.and_then(|program| std::path::Path::new(program).file_name());
        match name.and_then(|name| name.to_str()) {
            Some("claude") => Self::of_agent("claude-code"),
            Some(app @ ("pi" | "codex" | "opencode")) => Self::of_agent(app),
            _ => Self::Terminal,
        }
    }

    pub fn is_agent(self) -> bool {
        matches!(self, Self::Agent | Self::Pi | Self::Own(_))
    }

    /// What needs no person now is quiet, unless it is the active one. A logo keeps the colours of its
    /// file.
    pub fn view(self, status: Option<ProgramStatus>, is_active: bool, theme: &Theme) -> El {
        let is_calm = matches!(
            status,
            None | Some(ProgramStatus::Done | ProgramStatus::Idle)
        );
        let color = match is_calm && !is_active {
            true => theme.quiet,
            false => theme.ink,
        };
        let place = el().size(20.0, 20.0).center();
        place.child(self.icon((layout::icon::FULL, layout::icon::TINY), color, theme))
    }

    /// On the second line of a row, as quiet as its words.
    pub fn small(self, theme: &Theme) -> El {
        self.icon((layout::icon::TINY, layout::icon::TINY), theme.quiet, theme)
    }

    /// The same for all files. The plus of an empty pane would look like a button.
    pub fn kind(self) -> Self {
        match self {
            Self::File(_) => Self::Page,
            Self::Empty => Self::Panes,
            kind => kind,
        }
    }

    /// Where a chat has the picture of who writes.
    pub fn picture(self, theme: &Theme) -> El {
        // With a logo of 20, each cell of that of Pi is 5 points wide.
        pictured(self.icon((22.0, 20.0), theme.ink, theme), theme)
    }

    /// `size`: of a sign, and of a logo, which fills its box.
    fn icon(self, (size, logo): (f32, f32), color: Rgb, theme: &Theme) -> El {
        match self {
            Self::Note(level) => el().children(talk::sign(level, theme)),
            Self::Empty => icon(&PLUS, size).color(rgb(color)),
            Self::Terminal => icon(&TERMINAL, size).color(rgb(color)),
            Self::View => icon(&VIEW, size).color(rgb(color)),
            Self::Agent => icon(&AGENT, size).color(rgb(color)),
            Self::Page => icon(&PAGE, size).color(rgb(color)),
            Self::Panes => icon(&PANES, size).color(rgb(color)),
            // With a quarter of its width free on each side, as its rules ask. Each of its 4 cells is 3 points wide, so
            // its edges are sharp.
            Self::Pi => icon(&PI, logo),
            // The same for any other logo. One without colours of its own has that of the text.
            Self::Own(own) => match logos::get(own) {
                Some(own) => icon(own, logo).color(rgb(theme.ink)),
                None => icon(&AGENT, size).color(rgb(color)),
            },
            Self::File(file) => icon(file.icon(), size),
        }
    }
}

/// How large the place of a picture is: two lines of a chat.
pub const PICTURE: f32 = 36.0;

pub fn pictured(sign: El, theme: &Theme) -> El {
    let place = el().size(PICTURE, PICTURE).center();
    let place = place.radius(layout::round::CONTROL);
    place.fill(ground::control(theme)).child(sign)
}

/// Whether the files that some panes show are saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Files {
    /// They show none.
    None,
    Saved,
    /// At least one has text that would be lost.
    Unsaved,
}

/// The dot for [`Files::Unsaved`], and the space before it.
const UNSAVED: (f32, f32) = (6.0, 8.0);

impl Files {
    pub fn of<'a>(panes: impl IntoIterator<Item = &'a Content>) -> Files {
        panes
            .into_iter()
            .fold(Files::None, |all, content| match content {
                Content::Editor(editor) if editor.unsaved => Files::Unsaved,
                Content::Editor(_) if all == Files::None => Files::Saved,
                _ => all,
            })
    }

    /// The room that it takes after a name.
    pub fn width(self) -> f32 {
        match self {
            Files::None => 0.0,
            Files::Saved | Files::Unsaved => UNSAVED.0 + UNSAVED.1,
        }
    }

    /// What stands after the name. A saved file has the room too, so that the name does not move with a dot.
    pub fn view(self, theme: &Theme) -> Option<El> {
        let (size, before) = UNSAVED;
        let room = el().size(size, size).ml(before);
        match self {
            Files::None => None,
            Files::Saved => Some(room),
            Files::Unsaved => Some(room.radius(size / 2.0).fill(rgb(theme.quiet))),
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Files::None | Files::Saved => "",
            Files::Unsaved => ", not saved",
        }
    }
}

pub const DOT: f32 = 8.0;

/// Across the ring of an agent that works.
const RING: f32 = 14.0;

/// The sign of an agent that works: a ring of dashes, which stands still. In the sidebar, its name moves.
pub fn working(theme: &Theme) -> El {
    const DASHES: u8 = 8;
    const WIDTH: f32 = 1.5;
    /// Of the circle, what one dash takes without its two round ends.
    const DASH: f32 = 0.3;
    let radius = (RING - WIDTH) / 2.0;
    let dash = |shape: Shape, n: u8| {
        let point = |part: u8| {
            let turn = (f32::from(n) + DASH * f32::from(part) / 3.0) / f32::from(DASHES) * TAU;
            [
                RING / 2.0 + radius * turn.cos(),
                RING / 2.0 + radius * turn.sin(),
            ]
        };
        let points: Vec<_> = (0..=3).map(point).collect();
        shape.stroke_with(points, false, WIDTH, LineCap::Round, rgb(theme.active))
    };
    canvas((0..DASHES).fold(Shape::new(), dash)).size(RING, RING)
}

/// At the right end of the row of an agent that needs a person, is done, or has failed.
pub fn dot(status: ProgramStatus, theme: &Theme) -> Option<El> {
    let color = match status {
        ProgramStatus::Blocked { .. } => theme.needs_you,
        ProgramStatus::Error => theme.failed,
        ProgramStatus::Done => theme.done,
        ProgramStatus::Working | ProgramStatus::Idle => return None,
    };
    Some(el().size(DOT, DOT).radius(DOT / 2.0).fill(rgb(color)))
}
