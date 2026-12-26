//! The line at the bottom of the window: the folder of the active pane, and where its cursor is, or how
//! long its agent works or waits. Sizes and spaces are those of `docs/design/app.css`.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use kea_client::{ProgramStatus, Reported};
use rune::{Cursor, El, Icon, Tx, el, icon, row, spacer, text};

use crate::agent::DOT;
use crate::command::Action;
use crate::draw::rgb;
use crate::editor::Mode;
use crate::layout::LINE;
use crate::order::Did;
use crate::panel::Choice;
use crate::theme::Theme;
use crate::window::Window;

/// With the line above it.
pub const HEIGHT: f32 = 32.0 + LINE;

/// The dot on the bell.
const MARK: f32 = 6.0;

static BELL: Icon = Icon::svg(
    "bell",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M4 11.5V7a4 4 0 0 1 8 0v4.5M2 11.5h12M6.5 14h3"/></svg>"#,
);

/// Seconds since 1970, as the server counts them.
pub fn time() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

/// Since when an agent works or waits, when somebody knows it.
pub fn counts_from(agent: &Reported) -> Option<u64> {
    match agent.status {
        ProgramStatus::Working | ProgramStatus::Blocked { .. } => agent.since,
        ProgramStatus::Idle | ProgramStatus::Done | ProgramStatus::Error => None,
    }
}

/// The whole minutes that passed, and the seconds until there is one more.
pub fn minutes(since: u64, time: u64) -> (u64, u64) {
    let passed = time.saturating_sub(since);
    (passed / 60, 60 - passed % 60)
}

/// A part of the right end.
#[derive(Debug, PartialEq)]
pub enum Says {
    Words(String),
    /// The mode of an editor, and the word for it. It has the colour of the mode.
    Mode(Mode, &'static str),
}

/// What the agent does. `None`: nothing that one must know.
pub fn does(agent: &Reported, time: u64) -> Option<String> {
    let does = match agent.status {
        ProgramStatus::Working => "Working",
        ProgramStatus::Blocked { .. } => "Waiting",
        // Else, in a tab with several panes, nobody sees which one it was.
        ProgramStatus::Done => return Some("Done".to_owned()),
        ProgramStatus::Error => return Some("Failed".to_owned()),
        ProgramStatus::Idle => return None,
    };
    let Some(since) = counts_from(agent) else {
        return Some(does.to_owned());
    };
    Some(format!("{does} for {}", passed(since, time)))
}

/// How long that is, in words.
pub fn passed(since: u64, time: u64) -> String {
    match minutes(since, time).0 {
        0 => "less than a minute".to_owned(),
        min @ 1..60 => format!("{min} min"),
        min => format!("{} h {} min", min / 60, min % 60),
    }
}

/// The folder that the program last reported (OSC 7), or else the one that the pane started in.
/// `hosts`: the names of the machine of the pane. A shell that went on to another one, over SSH, reports a
/// folder that is not there. Then nobody knows the folder, and the footer has none.
pub fn folder(
    reported: &str,
    started: &str,
    hosts: &[String],
    home: Option<&Path>,
) -> Option<String> {
    let folder = match here(reported, hosts) {
        Reports::Here(folder) => folder,
        Reports::Nothing => started.to_owned(),
        Reports::Elsewhere => return None,
    };
    Some(in_home(&folder, home))
}

/// A folder in short.
pub fn in_home(folder: &str, home: Option<&Path>) -> String {
    let inside = home.and_then(|home| Path::new(folder).strip_prefix(home).ok());
    match inside {
        Some(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
        Some(inside) => format!("~/{}", inside.display()),
        None => folder.to_owned(),
    }
}

/// What a report says about the folder.
enum Reports {
    Here(String),
    /// A folder of another machine.
    Elsewhere,
    /// None, or one that nobody can read.
    Nothing,
}

/// The path in `file://<host>/<path>`, where some bytes are written as `%20`.
fn here(reported: &str, hosts: &[String]) -> Reports {
    let Some((host, path)) = reported
        .strip_prefix("file://")
        .and_then(|rest| Some(rest.split_at(rest.find('/')?)))
    else {
        return Reports::Nothing;
    };
    let name = short(host);
    let is_one = hosts.iter().any(|host| name.eq_ignore_ascii_case(host));
    if !(host.is_empty() || host == "localhost" || is_one) {
        return Reports::Elsewhere;
    }
    match decoded(path) {
        Some(path) => Reports::Here(path),
        None => Reports::Nothing,
    }
}

/// The name of a machine without that of its network.
pub fn short(host: &str) -> &str {
    host.split('.').next().unwrap_or_default()
}

fn decoded(path: &str) -> Option<String> {
    let mut parts = path.split('%');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    for part in parts {
        let code = part.get(..2)?;
        bytes.push(u8::from_str_radix(code, 16).ok()?);
        bytes.extend(&part.as_bytes()[2..]);
    }
    let path = String::from_utf8_lossy(&bytes);
    // What a terminal would obey has no place in the line.
    Some(path.replace(char::is_control, "\u{fffd}"))
}

/// `machine`: the name of another one, and what is wrong with its connection. This one needs no name.
/// `trouble`: what is wrong with the file of the person. It takes the place of the machine and the folder.
/// `has_missed`: an offer, a warning, or an error went away before the person saw it. Then the bell has a dot.
pub fn view(
    machine: Option<(&str, Option<&'static str>)>,
    folder: Option<String>,
    says: Vec<Says>,
    trouble: Option<String>,
    has_missed: bool,
    theme: &Theme,
) -> El {
    // Each digit has the same width, so that nothing moves while they change.
    let numbers = theme.font.features("'tnum' 1");
    let ink = rgb(theme.ink);
    let folder = folder.map(|folder| {
        let folder = text(folder).font(theme.font).color(ink);
        // The end of a folder says the most.
        folder.min_w(0.0).truncate_head()
    });
    let machine = machine.map(|(name, trouble)| {
        let name = match trouble {
            Some(trouble) => format!("{name}: {trouble}"),
            None => name.to_owned(),
        };
        text(name).font(theme.font).color(rgb(theme.quiet))
    });
    let trouble = trouble.map(|trouble| {
        let dot = el()
            .size(DOT, DOT)
            .radius(DOT / 2.0)
            .fill(rgb(theme.failed));
        let says = text(trouble.clone()).font(theme.font).color(ink);
        // The text gives way to what is at the right end, as the folder does: so it is a child of
        // the footer itself.
        let says = says
            .key("trouble")
            .role("alert")
            .label(trouble.clone())
            // A narrow window does not have all of it.
            .help(trouble)
            .min_w(0.0)
            .truncate();
        [dot, says]
    });
    let (machine, folder) = match trouble {
        Some(_) => (None, None),
        None => (machine, folder),
    };
    // The dot is close to its text. A machine and a folder stand further apart.
    let gap = match trouble {
        Some(_) => 8.0,
        None => 18.0,
    };
    let (color, help) = match has_missed {
        true => (theme.ink, "Notifications that you did not see"),
        false => (theme.quiet, "Notifications"),
    };
    let mark = has_missed.then(|| {
        let dot = el().size(MARK, MARK).radius(MARK / 2.0);
        dot.fill(rgb(theme.needs_you)).absolute(15.0, 3.0)
    });
    let bell = el()
        .key("bell")
        .role("button")
        .label(help)
        .help(help)
        .cursor(Cursor::Pointer)
        .size(24.0, 24.0)
        .center()
        .hover_group()
        .hover_fill(rgb(theme.selected))
        .on_press(|s: &mut Window, tx: &mut Tx| {
            s.does(Did::Chose(Choice::Act(Action::Notices)), tx);
        })
        .child(
            icon(&BELL, 16.0)
                .color(rgb(color))
                .group_color(rgb(theme.ink)),
        )
        .children(mark);
    let says = says.into_iter().map(|says| match says {
        Says::Words(words) => text(words).font(numbers).color(ink),
        Says::Mode(mode, word) => text(word).font(theme.medium).color(rgb(mode.color(theme))),
    });
    row()
        .pl(14.0)
        .pr(8.0)
        .gap(gap)
        .items_center()
        .border_sides([LINE, 0.0, 0.0, 0.0], rgb(theme.line))
        .pt(LINE)
        .children(trouble.into_iter().flatten())
        .children(machine)
        .children(folder)
        .child(spacer())
        .child(row().gap(12.0).children(says))
        // In the corner, where a longer or shorter text does not move it.
        .child(bell)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn it_says_how_long_an_agent_works_or_waits() {
        let says = |agent: Value, time| {
            let agent: Reported = serde_json::from_value(agent).unwrap();
            does(&agent, time).unwrap_or_default()
        };
        let works = |time| says(json!({ "state": "working", "since": 1000 }), time);
        assert_eq!(works(1059), "Working for less than a minute");
        assert_eq!(works(1060), "Working for 1 min");
        assert_eq!(works(1000 + 65 * 60), "Working for 1 h 5 min");
        // The clock of the other machine can be ahead.
        assert_eq!(works(900), "Working for less than a minute");
        let waits = json!({ "state": "blocked", "kind": "question", "since": 1000 });
        assert_eq!(says(waits, 1130), "Waiting for 2 min");
        // Since before the server started.
        assert_eq!(says(json!({ "state": "working" }), 1130), "Working");
        let ended = |state| says(json!({ "state": state, "since": 1000 }), 1130);
        assert_eq!(["idle", "done", "error"].map(ended), ["", "Done", "Failed"]);
    }

    #[test]
    fn the_folder_is_the_reported_one_when_it_is_on_this_machine() {
        let home = Some(Path::new("/home/me"));
        let folder = |reported| {
            folder(reported, "/home/me/code", &["pc".to_owned()], home).unwrap_or_default()
        };
        assert_eq!(folder(""), "~/code");
        assert_eq!(folder("file:///srv/a%20b/%C3%A9"), "/srv/a b/é");
        assert_eq!(folder("file://pc.lan/home/me"), "~");
        assert_eq!(folder("file://PC/home/mel"), "/home/mel");
        // Over SSH: the start folder would be a wrong answer.
        assert_eq!(folder("file://nas/srv"), "");
        // Not whole, or not such an address.
        for bad in ["file://pc", "file:///a%2", "file:///a%é", "nonsense"] {
            assert_eq!(folder(bad), "~/code");
        }
    }
}
