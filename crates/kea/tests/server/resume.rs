//! What comes back after a restart of the computer. For a test, that is a worker and a server that are both killed. A
//! script plays Claude Code: it says how it goes on with the command that the plugin of Kea runs.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::thread::sleep;
use std::time::Duration;

use kea_protocol::state::{Content, Life, PaneId, WorkerState};
use kea_protocol::text::Text;
use serde_json::json;

use crate::client::{Home, Server, Way, eventually};
use crate::editor::{Editors, neovims};
use crate::screens::shows;
use crate::workers::{becomes, both_ways, is_running, kill};

both_ways! {
    agents_come_back_in_their_panes_with_their_conversations
    what_the_shutdown_itself_ended_comes_back_too
    an_unknown_program_waits_for_the_person
}

/// Longer than a server needs to see that an end was no shutdown.
const NO_SHUTDOWN: Duration = Duration::from_secs(5);

/// The system shows it as `claude`, and not as a shell with a script.
const CLAUDE: &str = r#"#!/bin/bash
[ "$0" = claude ] || exec -a claude /bin/bash -c "$(tail -n +3 "$0")" claude "$@"
echo "$PWD: $*" >> "$HOME/started"
event='{ "hook_event_name": "UserPromptSubmit", "session_id": "'"${2-$KEA_PANE}"'" }'
printf %s "$event" | "$KEA_BIN" guide resumes
echo ready
while read -r line; do [ "$line" != bye ] || exit 0; done
"#;

fn home(way: Way) -> (Home, Server) {
    let home = Home::with_workers(way);
    let bin = home.path.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("claude"), CLAUDE).unwrap();
    fs::set_permissions(bin.join("claude"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("export PATH='{}':\"$PATH\"\n", bin.display());
    fs::write(home.path.join(".profile"), path).unwrap();
    let server = serve(&home);
    home.run(&["project", "new", "--local", "shop"]);
    (home, server)
}

fn serve(home: &Home) -> Server {
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    kea.arg("serve").env("SHELL", "/bin/bash");
    Server::start(kea, home.socket())
}

fn tab(home: &Home, more: &[&str]) -> u64 {
    let made = home.run(&[&["tab", "new", "shop"], more].concat());
    made["pane"].as_u64().unwrap()
}

/// How the agents were started, each once.
fn started(home: &Home) -> Vec<String> {
    let all = fs::read_to_string(home.path.join("started")).unwrap_or_default();
    all.lines().map(str::to_owned).collect()
}

/// So many programs said how they go on, and the server has it on disk.
fn have_said(home: &Home, count: usize) {
    let file = home.folder().join("resume.json");
    eventually("they said how they go on", || {
        let all = fs::read_to_string(&file).unwrap_or_default();
        all.matches(r#""process""#).count() == count
    });
}

fn kill_workers(home: &Home, server: Server) {
    let state = home.client().state();
    server.kill();
    for worker in state.workers {
        let WorkerState::Running { pid } = worker.state else {
            panic!("{worker:?}")
        };
        kill("-KILL", &pid.to_string());
    }
    // A Neovim does not end with its worker, but with the computer.
    let tabs = state.projects.iter().flat_map(|project| &project.tabs);
    let panes = tabs.flat_map(|tab| super::panes(&tab.layout, None));
    let neovims: BTreeSet<_> = panes
        .filter_map(|pane| match &pane.content {
            Content::Editor(editor) => Some(editor.state),
            _ => None,
        })
        .filter_map(|state| match state {
            Life::Running { pid } => Some(pid),
            _ => None,
        })
        .collect();
    for pid in neovims {
        kill("-KILL", &pid.to_string());
    }
}

fn restart(home: &Home, server: Server) -> Server {
    kill_workers(home, server);
    serve(home)
}

fn runs(home: &Home, pane: u64) {
    becomes(&mut home.client(), pane, "running again", is_running);
}

fn agents_come_back_in_their_panes_with_their_conversations(way: Way) {
    let (home, server) = home(way);
    let lead = tab(
        &home,
        &["--folder", "/usr", "--", "claude", "x", "first", "do it"],
    );
    home.run(&["pane", "rename", &lead.to_string(), "lead"]);
    home.run(&["pane", "orchestrator", &lead.to_string()]);
    let hidden = tab(&home, &["--folder", "/", "--", "claude", "x", "second"]);
    home.run(&["pane", "hide", &hidden.to_string()]);
    let shell = tab(&home, &["--folder", "/usr"]);
    home.run(&[
        "pane",
        "send",
        &shell.to_string(),
        "cd /etc && claude x third",
        "--enter",
    ]);
    let plain = tab(&home, &["--folder", "/usr"]);
    let ended = tab(&home, &["--", "claude", "x", "fourth"]);
    have_said(&home, 4);
    home.run(&["pane", "send", &ended.to_string(), "bye", "--enter"]);
    let is_ended = |life| matches!(life, Some(Life::Ended(_)));
    becomes(&mut home.client(), ended, "ended", is_ended);
    have_said(&home, 3);
    let before = started(&home).len();
    assert_eq!(before, 4);

    let mut server = restart(&home, server);
    let mut wanted = [
        "/usr: --resume first",
        "/: --resume second",
        "/etc: --resume third",
    ];
    wanted.sort_unstable();
    for _ in 0..2 {
        let begin = started(&home).len().min(before);
        eventually("they are there again", || started(&home).len() >= begin + 3);
        for pane in [lead, hidden, shell, plain] {
            runs(&home, pane);
        }
        have_said(&home, 3);
        let mut again = started(&home).split_off(before);
        again.sort_unstable();
        assert_eq!(again, wanted);
        assert!(is_ended(crate::workers::life(&mut home.client(), ended)));
        let shop = home.run(&["project", "show", "shop"])["project"].clone();
        assert_eq!(shop["orchestrator"], json!(lead));
        assert!(
            shop["tabs"].to_string().contains(r#""name":"lead""#),
            "{shop}"
        );
        assert_eq!(shop["hidden"].as_array().unwrap().len(), 1);
        // A server that starts alone starts nothing again: its worker lives.
        server.kill();
        server = serve(&home);
        sleep(Duration::from_millis(500));
    }
    // The shell of the person goes on below an agent that they typed, and a plain one is in its folder.
    home.run(&["pane", "send", &shell.to_string(), "bye", "--enter"]);
    for (pane, says) in [(shell, "in-shell"), (plain, "in-/usr")] {
        eventually("the shell reads", || {
            let line = if pane == shell {
                "echo in-shell"
            } else {
                "echo in-$PWD"
            };
            home.run(&["pane", "send", &pane.to_string(), line, "--enter"]);
            sleep(Duration::from_millis(100));
            let screen = home.run(&["capture", &pane.to_string()])["screen"].to_string();
            screen.contains(&format!("\"{says}\""))
        });
    }

    // A second restart, before any of them said something new.
    let before = started(&home).len();
    have_said(&home, 2);
    let _server = restart(&home, server);
    eventually("they are there once more", || {
        started(&home).len() == before + 2
    });
}

fn what_the_shutdown_itself_ended_comes_back_too(way: Way) {
    let (home, server) = home(way);
    let pane = tab(&home, &["--", "claude", "x", "first"]);
    have_said(&home, 1);
    let mut client = home.client();
    let Some(Life::Running { pid }) = crate::workers::life(&mut client, pane) else {
        panic!("it does not run")
    };
    kill("-TERM", &pid.to_string());
    becomes(&mut client, pane, "ended", |life| {
        matches!(life, Some(Life::Ended(_)))
    });
    // Its end is on the disk before the server goes.
    eventually("it is saved", || {
        let state = fs::read_to_string(home.state_file()).unwrap();
        state.contains(r#""ended""#)
    });
    let _server = restart(&home, server);
    runs(&home, pane);
    eventually("it goes on", || started(&home).len() == 2);
    assert!(started(&home)[1].ends_with("--resume first"));
}

fn an_unknown_program_waits_for_the_person(way: Way) {
    let (home, server) = home(way);
    let script = r#"echo "$1" >> "$HOME/ran"; exec sleep 1000"#;
    let pane = tab(&home, &["--", "sh", "-c", script, "sh", "two words"]);
    let ran = || fs::read_to_string(home.path.join("ran")).unwrap_or_default();
    eventually("it runs", || ran() == "two words\n");
    let server = restart(&home, server);
    let is_lost = |life| life == Some(Life::Lost);
    becomes(&mut home.client(), pane, "lost", is_lost);
    sleep(NO_SHUTDOWN);
    // Also of the next server.
    server.kill();
    let _server = serve(&home);
    assert_eq!(ran(), "two words\n");
    home.run(&["pane", "start", &pane.to_string(), "--again"]);
    runs(&home, pane);
    eventually("it runs again", || ran() == "two words\ntwo words\n");
}

#[test]
fn a_worker_that_somebody_ends_brings_nothing_back_by_itself() {
    let (home, server) = home(Way::Session);
    let pane = tab(&home, &["--", "claude", "x", "first"]);
    have_said(&home, 1);
    let WorkerState::Running { pid } = home.client().state().workers[0].state else {
        panic!("no worker")
    };
    kill("-KILL", &pid.to_string());
    becomes(&mut home.client(), pane, "lost", |life| {
        life == Some(Life::Lost)
    });
    sleep(NO_SHUTDOWN);
    server.kill();
    let _server = serve(&home);
    sleep(Duration::from_secs(1));
    assert_eq!(started(&home).len(), 1);
    home.run(&["pane", "start", &pane.to_string(), "--again"]);
    shows(&home, pane, "ready");
    assert!(started(&home)[1].ends_with("--resume first"));
}

#[test]
fn many_agents_start_a_few_at_a_time_and_the_shown_ones_first() {
    let (home, server) = home(Way::Session);
    let mut panes = Vec::new();
    for name in ["a", "b", "c", "d", "e"] {
        panes.push(tab(&home, &["--", "claude", "x", name]));
    }
    home.run(&["pane", "hide", &panes[0].to_string()]);
    home.run(&["pane", "hide", &panes[1].to_string()]);
    have_said(&home, 5);
    let server = restart(&home, server);
    eventually("the first three are there", || started(&home).len() == 8);
    sleep(Duration::from_secs(1));
    let again = started(&home).split_off(5);
    let hidden = |line: &String| line.ends_with(" a") || line.ends_with(" b");
    assert!(again.len() == 3 && !again.iter().any(hidden), "{again:?}");
    // The two that wait come back also when the server ends before their turn.
    server.kill();
    let _server = serve(&home);
    for pane in panes {
        runs(&home, pane);
    }
    eventually("each came back once", || started(&home).len() == 10);
}

#[test]
fn an_agent_that_cannot_start_again_says_why_and_leaves_a_shell() {
    let (home, server) = home(Way::Session);
    let pane = tab(&home, &["--", "claude", "x", "first"]);
    have_said(&home, 1);
    kill_workers(&home, server);
    fs::remove_file(home.path.join("bin/claude")).unwrap();
    fs::write(home.path.join(".profile"), "export PATH=/usr/bin:/bin\n").unwrap();
    let server = serve(&home);
    let is_ended = |life| matches!(life, Some(Life::Ended(_)));
    becomes(&mut home.client(), pane, "ended", is_ended);
    let says = "This did not start again after a restart: claude --resume first";
    shows(&home, pane, says);
    // Never again by itself.
    sleep(NO_SHUTDOWN);
    let _server = restart(&home, server);
    sleep(Duration::from_secs(1));
    assert!(is_ended(crate::workers::life(&mut home.client(), pane)));
    // What Enter does there.
    home.run(&["pane", "start", &pane.to_string()]);
    runs(&home, pane);
}

#[test]
fn an_editor_opens_its_files_again() {
    for folder in neovims() {
        let mut editors = Editors::new(&folder);
        let panes = ["shop/a.txt", "shop/b.txt", "other.txt"].map(|file| editors.edit(file, &[]));
        kill_workers(&editors.home, editors.server.take().unwrap());
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        for (pane, file) in panes.iter().zip(["a.txt", "b.txt", "other.txt"]) {
            eventually("the file is open", || {
                let state = editors.home.client().state();
                let tabs = state.projects.iter().flat_map(|project| &project.tabs);
                let mut all = tabs.flat_map(|tab| super::panes(&tab.layout, None));
                let there = all.find(|there| there.id == PaneId(pane.parse().unwrap()));
                matches!(&there.unwrap().content, Content::Editor(editor)
                    if matches!(editor.state, Life::Running { .. })
                        && matches!(&editor.file, Text::Utf8(name) if name.ends_with(file)))
            });
            assert_eq!(editors.lua(pane, "vim.fn.expand('%:t')"), file);
        }
    }
}
