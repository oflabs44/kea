//! The line at the bottom of the window: the folder of the active pane, and where its cursor is, or how
//! the work of its agent ended. Sizes and spaces are those of `docs/design/app.css`.

use std::cmp::Reverse;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use kea_client::{FooterWord, Level, ProgramStatus, ProjectId, Reported};
use rune::text::advance;
use rune::{Cursor, El, Icon, Tx, el, icon, row, spacer, text};

use crate::agent::DOT;
use crate::command::Action;
use crate::draw::rgb;
use crate::editor::Mode;
use crate::editor::look::Mark;
use crate::layout::{EDGE, LINE};
use crate::order::Did;
use crate::panel::Choice;
use crate::tasks;
use crate::theme::Theme;
use crate::window::Window;

/// With the line above it.
pub const HEIGHT: f32 = 32.0 + LINE;

/// The dot on the bell.
const MARK: f32 = 6.0;
/// The box of a sign in the corner.
const SIGN: f32 = 24.0;
/// The bell ends at the edge, and not its box.
const END: f32 = EDGE - 6.0;
/// Between things that have nothing to do with each other, and between the parts of one.
const APART: f32 = 18.0;
const NEAR: f32 = 12.0;

static BELL: Icon = Icon::svg(
    "bell",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M4 11.5V7a4 4 0 0 1 8 0v4.5M2 11.5h12M6.5 14h3"/></svg>"#,
);

/// Seconds since 1970, as the server counts them.
pub fn time() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

/// The whole minutes that passed, and the seconds until there is one more.
pub fn minutes(since: u64, time: u64) -> (u64, u64) {
    let passed = time.saturating_sub(since);
    (passed / 60, 60 - passed % 60)
}

/// Which signs in the corner have a dot.
pub struct Marks {
    /// An offer, a warning, or an error went away before the person saw it.
    pub has_missed: bool,
    /// Whether a task waits for the person. `None`: the sidebar says it.
    pub has_task: Option<bool>,
}

/// What plugins say here, by their names, and the width of the footer.
pub struct Words<'a> {
    pub all: Vec<&'a FooterWord>,
    pub width: f32,
}

/// What each plugin says about this project, or else about the machine.
pub fn said(all: &[FooterWord], project: Option<ProjectId>) -> Vec<&FooterWord> {
    let is_own = |word: &FooterWord| word.project.is_some() && word.project == project;
    let has_own = |plugin: &str| all.iter().any(|word| word.plugin == plugin && is_own(word));
    let is_said =
        |word: &&FooterWord| is_own(word) || word.project.is_none() && !has_own(&word.plugin);
    all.iter().filter(is_said).collect()
}

/// A part of the right end.
#[derive(Debug, PartialEq)]
pub enum Says {
    Words(String),
    /// The mode of an editor, and the word for it. It has the colour of the mode.
    Mode(Mode, &'static str),
}

/// How the work of an agent ended. That it works or waits, one sees in its pane.
pub fn ended(agent: &Reported) -> Option<&'static str> {
    match agent.status {
        // Else, in a tab with several panes, nobody sees which one it was.
        ProgramStatus::Done => Some("Done"),
        ProgramStatus::Error => Some("Failed"),
        ProgramStatus::Working | ProgramStatus::Blocked { .. } | ProgramStatus::Idle => None,
    }
}

/// The same, as short as it can be.
pub fn ago(since: u64, time: u64) -> String {
    match minutes(since, time).0 {
        0 => "now".to_owned(),
        min @ 1..60 => format!("{min} min"),
        min @ 60..2880 => format!("{} h", min / 60),
        min => format!("{} days", min / 1440),
    }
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
/// `words`: they get only the room that all the rest leaves, and go one by one, a warning after the others.
pub fn view(
    machine: Option<(&str, Option<&'static str>)>,
    folder: Option<String>,
    says: Vec<Says>,
    trouble: Option<String>,
    words: Words,
    marks: Marks,
    theme: &Theme,
) -> El {
    // Each digit has the same width, so that nothing moves while they change.
    let numbers = theme.font.features("'tnum' 1");
    let ink = rgb(theme.ink);
    let wide = |says: &str, font| advance(says, font).ceil();
    let machine = machine.map(|(name, trouble)| match trouble {
        Some(trouble) => format!("{name}: {trouble}"),
        None => name.to_owned(),
    });
    // With their whole length.
    let left: Vec<f32> = match &trouble {
        Some(trouble) => vec![DOT, wide(trouble, theme.font)],
        None => (machine.iter().chain(&folder))
            .map(|says| wide(says, theme.font))
            .collect(),
    };
    let folder = folder.map(|folder| {
        let folder = text(folder).font(theme.font).color(ink);
        // The end of a folder says the most.
        folder.min_w(0.0).truncate_head()
    });
    let machine = machine.map(|name| text(name).font(theme.font).color(rgb(theme.quiet)));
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
        None => APART,
    };
    let bell = match marks.has_missed {
        true => "Notifications that you did not see",
        false => "Notifications",
    };
    let bell = sign(
        "bell",
        &BELL,
        bell,
        marks.has_missed,
        Action::Notices,
        theme,
    );
    let tasks = marks.has_task.map(|has_task| {
        let help = match has_task {
            true => "Tasks: one waits for you",
            false => "Tasks",
        };
        let action = Action::Tasks;
        sign("tasks", &tasks::SIGN, help, has_task, action, theme)
    });
    let signs = SIGN * (1.0 + marks.has_task.map_or(0.0, |_| 1.0));
    let right: f32 = (says.iter())
        .map(|says| match says {
            Says::Words(words) => wide(words, numbers) + NEAR,
            Says::Mode(_, word) => wide(word, theme.medium) + NEAR,
        })
        .sum();
    // With a gap for each at the left, and for the space, what is said, and the signs.
    let gaps = gap * (left.len() + 2) as f32;
    let taken = EDGE + left.iter().sum::<f32>() + gaps + right + signs + END;
    let mut room = words.width - taken;
    let mut fit: Vec<_> = words.all.into_iter().enumerate().collect();
    fit.sort_by_key(|(_, word)| Reverse(word.level));
    let has_room = |(_, word): &(usize, &FooterWord)| {
        room -= wide(&word.text, numbers) + APART;
        room >= 0.0
    };
    let mut fit: Vec<_> = fit.into_iter().take_while(has_room).collect();
    // By their names again, so that none changes its place when another one warns.
    fit.sort_by_key(|(at, _)| *at);
    let words = fit.into_iter().map(|(_, word)| {
        let color = match word.level {
            Level::Info => theme.quiet,
            Level::Warning => Mark::Warning.color(theme),
            Level::Error => Mark::Error.color(theme),
        };
        text(word.text.clone())
            .key(format!("word-{}", word.plugin))
            .font(numbers)
            .color(rgb(color))
            .nowrap()
            .help(format!("From the plugin {}", word.plugin))
    });
    let words: Vec<El> = words.collect();
    let says = says.into_iter().map(|says| match says {
        Says::Words(words) => text(words).font(numbers).color(ink),
        Says::Mode(mode, word) => text(word).font(theme.medium).color(rgb(mode.color(theme))),
    });
    row()
        .pl(EDGE)
        .pr(END)
        .gap(gap)
        .items_center()
        .border_sides([LINE, 0.0, 0.0, 0.0], rgb(theme.line))
        .pt(LINE)
        .children(trouble.into_iter().flatten())
        .children(machine)
        .children(folder)
        .child(spacer())
        .child(row().gap(NEAR).children(says))
        // Without one, there is no gap for them.
        .children((!words.is_empty()).then(|| row().gap(APART).children(words)))
        // In the corner, where a longer or shorter text does not move them.
        .child(row().children(tasks).child(bell))
}

/// A button in the corner. `is_marked`: with the orange dot.
fn sign(
    key: &'static str,
    sign: &'static Icon,
    help: &'static str,
    is_marked: bool,
    action: Action,
    theme: &Theme,
) -> El {
    let mark = is_marked.then(|| {
        let dot = el().size(MARK, MARK).radius(MARK / 2.0);
        dot.fill(rgb(theme.needs_you)).absolute(15.0, 3.0)
    });
    let color = if is_marked { theme.ink } else { theme.quiet };
    el().key(key)
        .role("button")
        .label(help)
        .help(help)
        .cursor(Cursor::Pointer)
        .size(SIGN, SIGN)
        .center()
        .hover_group()
        .hover_fill(rgb(theme.selected))
        .on_press(move |s: &mut Window, tx: &mut Tx| {
            s.does(Did::Chose(Choice::Act(action)), tx);
        })
        .child(
            icon(sign, 16.0)
                .color(rgb(color))
                .group_color(rgb(theme.ink)),
        )
        .children(mark)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_for_the_project_takes_the_place_of_that_for_the_machine() {
        let word = |plugin: &str, project: Option<u64>| FooterWord {
            plugin: plugin.to_owned(),
            project: project.map(ProjectId),
            text: String::new(),
            level: Level::Info,
        };
        let all = [
            word("both", None),
            word("both", Some(1)),
            word("both", Some(2)),
            word("one", Some(1)),
            word("week", None),
        ];
        let said = |project: Option<u64>| {
            let said = said(&all, project.map(ProjectId)).into_iter();
            let said = said.map(|word| (&*word.plugin, word.project.map(|id| id.0)));
            said.collect::<Vec<_>>()
        };
        let (one, two) = (Some(1), Some(2));
        assert_eq!(said(one), [("both", one), ("one", one), ("week", None)]);
        assert_eq!(said(two), [("both", two), ("week", None)]);
        assert_eq!(said(Some(3)), [("both", None), ("week", None)]);
        assert_eq!(said(None), [("both", None), ("week", None)]);
    }

    #[test]
    fn a_time_is_in_words() {
        assert_eq!(passed(1000, 1059), "less than a minute");
        assert_eq!(passed(1000, 1060), "1 min");
        assert_eq!(passed(1000, 1000 + 65 * 60), "1 h 5 min");
        // The clock of the other machine can be ahead.
        assert_eq!(passed(1000, 900), "less than a minute");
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
