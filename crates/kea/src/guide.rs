//! `kea guide`: what an agent in a pane needs to know, made from the commands of the server, so that it
//! names none that is not there. Adapted from Kea v1 (`src/skill.rs`), which had a skill and a hook.

use std::ffi::OsString;

use kea_client::{Command, Layout, Project};

use crate::cli::{Found, clean, find};

pub const HELP: &str = "\
Tells an agent how to work with the panes and files of this Kea.

Usage: kea guide [--json]

In a pane of Kea, it also says which pane that is.
";

/// How an agent calls the `kea` of its pane, in the shell.
const KEA: &str = "\"$KEA_BIN\"";

struct Example {
    about: &'static str,
    /// What the shell has around the command.
    around: [&'static str; 2],
    /// The command, as somebody types it after `kea`.
    words: &'static str,
}

const fn plain(about: &'static str, words: &'static str) -> Example {
    let around = ["", ""];
    Example {
        about,
        around,
        words,
    }
}

const EXAMPLES: [Example; 14] = [
    plain("See the projects", "project list"),
    plain(
        "See the tabs and panes of one, by its name",
        "project show shop",
    ),
    plain(
        "Open a pane beside yours with a program. It prints 'pane: 7', and 7 is the new pane",
        "split -- npm test",
    ),
    plain(
        "The same with a shell, below yours",
        "split --direction down",
    ),
    plain(
        "Start a program in an empty pane",
        "pane start 7 -- npm test",
    ),
    plain(
        "Type a line into a pane, with Enter",
        "pane send 7 'echo hello' --enter",
    ),
    plain("Press keys in it", "pane press 7 ctrl+c"),
    plain("Read its screen", "capture 7"),
    plain("Read also 200 rows from before it", "capture 7 --lines 200"),
    plain(
        "Wait until its program ends. It ends with the same exit code, or 124 when the time is over",
        "wait 7 --timeout 5m",
    ),
    Example {
        about: "Wait for a text on its screen, 60 seconds at most",
        around: [
            "for i in $(seq 60); do ",
            " | grep -q 'ready' && break; sleep 1; done",
        ],
        words: "capture 7",
    },
    plain(
        "Open a file at a line, in an editor beside your pane",
        "edit src/main.rs --line 20",
    ),
    plain("Hide a pane. What runs in it goes on", "pane close 7"),
    plain("End a pane that you opened, and all in it", "pane end 7"),
];

fn words(example: &Example) -> Vec<OsString> {
    // Enough for the lines above: no quoted word begins or ends inside another one.
    let parts = example.words.split('\'').enumerate();
    let words = parts.flat_map(|(at, part)| match at % 2 {
        0 => part.split_whitespace().map(OsString::from).collect(),
        _ => vec![part.into()],
    });
    words.collect()
}

/// `place`: where the agent is, from [`place`].
pub fn text(commands: &[Command], place: Option<String>) -> String {
    let place = place.map_or(String::new(), |place| format!("{place}\n"));
    let mut text = format!(
        "\
Kea is a development environment: projects have tabs, and tabs have panes with
terminals and editors. You can do there all that a person can, with commands.
{place}
Call it as {KEA}. A plain 'kea' can be another one.
Without a pane, a command that needs one takes yours.

"
    );
    // The server can be older than this program.
    let known =
        |example: &&Example| matches!(find(commands, &words(example)), Ok(Found::Command(..)));
    for example in EXAMPLES.iter().filter(known) {
        let [before, after] = example.around;
        text += &format!(
            "{}:\n  {before}{KEA} {}{after}\n",
            example.about, example.words
        );
    }
    text += &format!(
        "
Rules:
- Do not close, end, or type into a pane that you did not open, unless you are
  asked to.
- Every pane is on this machine. Only '--on <machine>' reaches another one, so use
  it only when you are asked to. A pane number is then one of that machine.

All commands. '{KEA} <command> --help' explains one, and '--json' after a command
gives its result as JSON:
"
    );
    let names: Vec<_> = (commands.iter())
        .map(|command| clean(&command.name.replace('.', " ")))
        .collect();
    let mut line = String::new();
    for name in names {
        if line.len() + name.len() > 76 {
            text += &format!(" {line}\n");
            line.clear();
        }
        line += &format!(" {name},");
    }
    text + &format!(" {}\n", line.trim_end_matches(','))
}

/// Says where the pane of `KEA_PANE` is. Nothing when this server does not have it.
pub fn place(projects: &[Project], own: &str) -> Option<String> {
    let (id, worker) = own.split_once('@')?;
    let id: u64 = id.parse().ok()?;
    let is_own =
        |project: &&Project| (project.worker.as_ref()).is_some_and(|w| w.as_str() == worker);
    let project = projects.iter().find(is_own)?;
    let name = clean(&project.name);
    if project.hidden.iter().any(|hidden| hidden.pane.id.0 == id) {
        return Some(format!(
            "You are in pane {id} of the project '{name}'. It is hidden: no tab shows it."
        ));
    }
    let tab = (project.tabs.iter()).find(|tab| has(&tab.layout, id))?;
    let called = tab
        .name
        .as_ref()
        .map(|name| format!(" ('{}')", clean(name)));
    Some(format!(
        "You are in pane {id} of tab {}{} of the project '{name}'.",
        tab.id.0,
        called.unwrap_or_default()
    ))
}

fn has(layout: &Layout, id: u64) -> bool {
    match layout {
        Layout::Pane(pane) => pane.id.0 == id,
        Layout::Split { parts, .. } => parts.iter().any(|part| has(&part.layout, id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::arguments;

    /// A command that gets another name or other arguments must take the guide with it.
    #[test]
    fn each_example_is_a_command_that_works() {
        let commands = kea_server::commands();
        for example in &EXAMPLES {
            let words = words(example);
            let Ok(Found::Command(command, rest)) = find(&commands, &words) else {
                panic!("'{}' is no command", example.words);
            };
            // Those without a pane take the one that they run in, and here is none.
            let with_pane = [&["7".into()], rest].concat();
            let reads = |words: &[OsString]| arguments(command, words, false).map(|_| ());
            if let Err(why) = reads(rest).or_else(|_| reads(&with_pane)) {
                panic!("'{}': {why}", example.words);
            }
        }
        let guide = text(&commands, Some("You are here.".to_owned()));
        assert!(guide.lines().count() < 60, "{guide}");
    }
}
