//! How Kea shows a program that says what it does: its name, its sign, and its state. The titles of the
//! panes and the sidebar both take it from here.

use kea_client::{Need, ProgramStatus};
use kea_term::Rgb;
use rune::{El, Icon, el, icon};

use crate::draw::rgb;
use crate::sidebar::Shimmer;
use crate::theme::Theme;

/// The signs of the design (`docs/design/app.js`). Every agent has the same one: the terms of the Claude
/// and Pi logos do not allow what the design does with them (see `NOTICE.md`).
static AGENT: Icon = Icon::svg(
    "agent",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m8 2 6 6-6 6-6-6zM6 8h4"/></svg>"#,
);
static TERMINAL: Icon = Icon::svg(
    "terminal",
    r#"<svg viewBox="0 0 16 16"><path fill="currentColor" fill-rule="evenodd" d="M1 2h14v9.5L12.5 14H1zM3.6 5.1 6.5 8 3.6 10.9l1.1 1.1 4-4-4-4zM8.75 10.4V12h3.75v-1.6z"/></svg>"#,
);

/// As a person knows it. `app`: as it calls itself.
pub fn name(app: &str) -> &str {
    match app {
        "claude-code" => "Claude",
        "pi" => "Pi",
        other => other,
    }
}

/// In the words of the design, for a screen reader.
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

/// An agent and what it does: a dot, or a shimmer while it works. Without a status, it is a
/// terminal. `behind`: the colour under the sign.
pub fn sign(
    status: Option<ProgramStatus>,
    is_active: bool,
    behind: Rgb,
    theme: &Theme,
    shimmer: Shimmer,
) -> El {
    let calm = match is_active {
        true => theme.ink,
        false => theme.quiet,
    };
    let shape = if status.is_some() { &AGENT } else { &TERMINAL };
    let still = |color| icon(shape, 16.0).color(rgb(color));
    let (dot, sign) = match status {
        Some(ProgramStatus::Blocked { .. }) => (Some(theme.needs_you), still(theme.ink)),
        Some(ProgramStatus::Error) => (Some(theme.failed), still(theme.ink)),
        Some(ProgramStatus::Working) => (None, shimmer.over(shape, theme.ink)),
        Some(ProgramStatus::Done) => (Some(theme.done), still(calm)),
        Some(ProgramStatus::Idle) | None => (None, still(calm)),
    };
    let round = |x, y, size: f32, color| {
        let round = el().absolute(x, y).size(size, size).radius(size / 2.0);
        round.fill(rgb(color))
    };
    el().size(20.0, 20.0)
        .center()
        .child(sign)
        .children(dot.into_iter().flat_map(|color| {
            // The outer one cuts the sign off around the dot.
            [
                round(12.0, -3.0, 12.0, behind),
                round(14.0, -1.0, 8.0, color),
            ]
        }))
}
