//! What the header of the active pane says beside its title: the folder, what is wrong with a file of the person, the
//! words of plugins, which name this place the footer, and the state of an editor. And times, in words.

use std::cmp::Reverse;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use kea_client::{FooterWord, Level, ProjectId};
use rune::text::advance;
use rune::{El, el, text};

use crate::agent::DOT;
use crate::draw::rgb;
use crate::editor::Mode;
use crate::editor::look::Mark;
use crate::theme::Theme;

/// Between the words of two plugins.
const APART: f32 = 12.0;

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

/// What each plugin says about this project, or else about the machine.
pub fn said(all: &[FooterWord], project: Option<ProjectId>) -> Vec<&FooterWord> {
    let is_own = |word: &FooterWord| word.project.is_some() && word.project == project;
    let has_own = |plugin: &str| all.iter().any(|word| word.plugin == plugin && is_own(word));
    let is_said =
        |word: &&FooterWord| is_own(word) || word.project.is_none() && !has_own(&word.plugin);
    all.iter().filter(is_said).collect()
}

/// What the active pane says of itself in its header.
#[derive(Debug, PartialEq)]
pub enum Says {
    Words(String),
    /// The agent. Its dot in the sidebar and its pane say the rest.
    Failed,
    /// The mode of an editor, and the word for it. It has the colour of the mode.
    Mode(Mode, &'static str),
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
/// folder that is not there. Then nobody knows the folder.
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
pub enum Reports {
    Here(String),
    /// A folder of another machine.
    Elsewhere,
    /// None, or one that nobody can read.
    Nothing,
}

/// The path in `file://<host>/<path>`, where some bytes are written as `%20`.
pub fn here(reported: &str, hosts: &[String]) -> Reports {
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

pub fn decoded(path: &str) -> Option<String> {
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

/// What is wrong, after its dot. The text gives way to what is at the right end, as a folder does: so it is a child of the
/// row itself.
pub fn wrong(trouble: String, theme: &Theme) -> [El; 2] {
    let dot = el()
        .size(DOT, DOT)
        .radius(DOT / 2.0)
        .fill(rgb(theme.failed));
    let says = text(trouble.clone()).font(theme.font).color(rgb(theme.ink));
    let says = says
        .key("trouble")
        .role("alert")
        .label(trouble.clone())
        // A narrow window does not have all of it.
        .help(trouble)
        .min_w(0.0)
        .truncate();
    [dot, says]
}

/// The words that have room in this width. Those that warn go last.
pub fn fitting(words: Vec<&FooterWord>, mut room: f32, theme: &Theme) -> Vec<El> {
    // Each digit has the same width, so that nothing moves while they change.
    let numbers = theme.font.features("'tnum' 1");
    let mut fit: Vec<_> = words.into_iter().enumerate().collect();
    fit.sort_by_key(|(_, word)| Reverse(word.level));
    let has_room = |(_, word): &(usize, &FooterWord)| {
        room -= advance(&word.text, numbers).ceil() + APART;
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
            .mr(APART)
            .help(format!("From the plugin {}", word.plugin))
    });
    words.collect()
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
            ring: None,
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
