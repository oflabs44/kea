//! What comes back after a restart of the computer. For a test, that is a worker and a server that are both killed. A
//! script plays Claude Code: it says how it goes on with the command that the plugin of Kea runs.

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::thread::sleep;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use kea_client::Error;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Content, Life, PaneId, WorkerState};
use kea_protocol::text::Text;
use serde_json::{Value, json};

use crate::client::{Home, Server, Way, eventually};
use crate::editor::{Editors, neovims};
use crate::screens::shows;
use crate::streams::{View, block_on, open};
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
while read -r line; do
  [ "$line" != bye ] || exit 0
  # A `claude -p` that its tool runs has no terminal, and has the hook too.
  [ "$line" != inner ] || perl -MPOSIX -e 'setsid; exec @ARGV' /bin/bash -c '
    exec -a claude /bin/bash -c '\''cd /etc; echo "{\"session_id\":\"inner\"}" | "$KEA_BIN" guide resumes; echo'\'' claude' </dev/null
  # A tool that writes a report of its own, with another folder.
  [ "$line" != forge ] || perl -MDigest::SHA=sha256_hex -MMIME::Base64 -e '
    my $b = "pid=$ARGV[0]:time=" . time . ":argv=" . join(",", map { encode_base64($_, "") } qw(claude --resume forged))
      . ":cwd=" . encode_base64("/etc", "");
    print "\e]7577;$b:mac=" . sha256_hex("$b:$ENV{OSC7577_TOKEN}") . "\e\\"' $$
  # Another conversation, and then so much output that the worker gets a picture and drops the report.
  if [ "$line" = other ]; then
    echo '{ "hook_event_name": "UserPromptSubmit", "session_id": "other" }' | "$KEA_BIN" guide resumes
    yes | head -c 5000000
  fi
  # The end of a turn, as its link says it. The last answer comes into the file after that.
  if [ "$line" = turn ]; then
    file="$HOME/.claude/projects/-usr/$2.jsonl"
    mkdir -p "${file%/*}" && echo question >"$file"
    "$KEA_BIN" agent turn stopped "$2" "$file" && { sleep 0.1; echo answer >>"$file"; }
    # Neither a tool speaks for it, nor is each file a conversation, nor each file that of this ID.
    /bin/bash -c '"$KEA_BIN" agent turn done "$0" "$1"; echo "tool $?"' "$2" "$file"
    # Nor one whose parent is gone.
    /bin/bash -c '(sleep 0.3; exec "$KEA_BIN" agent turn done "$0" "$1" 2>"$HOME/orphan-$0") &' "$2" "$file"
    "$KEA_BIN" agent turn done "$2" "$HOME/started"; echo "file $?"
    "$KEA_BIN" agent turn done other "$file"; echo "id $?"
  fi
  # The same for a file that the test wrote.
  [ "$line" != ended ] || "$KEA_BIN" agent turn done "$2" "$HOME/.claude/projects/-usr/$2.jsonl"
  # A program that it runs, which speaks for it.
  [ "$line" != parent ] || parent
  echo "did $line"
done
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
#[track_caller]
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
        "cd /usr/share && claude x third",
        "--enter",
    ]);
    let plain = tab(&home, &["--folder", "/usr"]);
    let ended = tab(&home, &["--", "claude", "x", "fourth"]);
    have_said(&home, 4);
    // While they run, also below a shell, a pane says which conversation it has.
    for (pane, id) in [(lead, "first"), (shell, "third")] {
        let says = home.run(&["pane", "again", &pane.to_string()]);
        assert_eq!(says["command"], json!(format!("claude --resume {id}")));
    }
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
        "/usr/share: --resume third",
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
            // Between the end of the agent and the start of the shell, nothing takes it.
            let sent = home.kea(&["pane", "send", &pane.to_string(), line, "--enter"]);
            sleep(Duration::from_millis(100));
            let screen = home.run(&["capture", &pane.to_string()])["screen"].to_string();
            sent.status.success() && screen.contains(&format!("\"{says}\""))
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
fn what_an_agent_runs_takes_neither_its_conversation_nor_its_folder() {
    let (home, server) = home(Way::Session);
    let start = |id| tab(&home, &["--folder", "/usr", "--", "claude", "x", id]);
    let (outer, forged) = (start("outer"), start("mine"));
    have_said(&home, 2);
    for (pane, line) in [(outer, "inner"), (forged, "forge")] {
        home.run(&["pane", "send", &pane.to_string(), line, "--enter"]);
        shows(&home, pane, &format!("did {line}"));
    }
    // Nothing tells one that names another conversation on purpose from the agent, but the folder stays.
    eventually("the server heard it", || {
        let file = fs::read_to_string(home.folder().join("resume.json"));
        file.is_ok_and(|all| all.contains("forged"))
    });
    let _server = restart(&home, server);
    eventually("they are there again", || started(&home).len() == 4);
    let mut again = started(&home).split_off(2);
    again.sort_unstable();
    assert_eq!(again, ["/usr: --resume forged", "/usr: --resume outer"]);
}

#[test]
fn agents_of_many_projects_wait_for_each_other_and_for_nothing_else() {
    let (home, server) = home(Way::Session);
    let names = ["shop", "b", "c", "d", "e"];
    for name in &names[1..] {
        home.run(&["project", "new", "--local", name]);
    }
    for name in names {
        for _ in 0..3 {
            home.run(&["tab", "new", name, "--", "claude", "x", name]);
        }
    }
    have_said(&home, 15);
    let _server = restart(&home, server);
    let begin = Instant::now();
    eventually("all are there again", || started(&home).len() == 30);
    // Five times three, with 3 seconds for each.
    let took = begin.elapsed();
    println!("15 agents in 5 projects took {took:?}");
    assert!(took < Duration::from_secs(24), "{took:?}");
}

#[test]
fn agents_that_the_shutdown_ended_come_back_with_the_next_server_too() {
    let (home, server) = home(Way::Session);
    let mut panes = Vec::new();
    for _ in 0..5 {
        panes.push(tab(&home, &["--", "claude", "x", "a"]));
    }
    let gone = tab(&home, &["--", "claude", "x", "gone"]);
    have_said(&home, 6);
    // The person ended this one before.
    home.run(&["pane", "send", &gone.to_string(), "bye", "--enter"]);
    have_said(&home, 5);
    let mut client = home.client();
    for pane in &panes {
        let Some(Life::Running { pid }) = crate::workers::life(&mut client, *pane) else {
            panic!("it does not run")
        };
        kill("-TERM", &pid.to_string());
    }
    eventually("their end is saved", || {
        let state = fs::read_to_string(home.state_file()).unwrap();
        state.matches(r#""ended""#).count() == 6
    });
    let server = restart(&home, server);
    eventually("the first three are there", || started(&home).len() == 9);
    server.kill();
    let _server = serve(&home);
    eventually("the others too", || started(&home).len() == 11);
    for pane in panes {
        runs(&home, pane);
    }
    sleep(NO_SHUTDOWN);
    assert_eq!(started(&home).len(), 11);
}

/// A disk that is slow with `resume.json`: until somebody reads from the pipe or removes it, the server cannot write there.
struct Held(std::path::PathBuf);

impl Held {
    fn new(home: &Home) -> Held {
        let file = home.folder().join("resume.json.new");
        let made = std::process::Command::new("mkfifo").arg(&file).status();
        assert!(made.unwrap().success());
        Held(file)
    }

    /// The server that waited for it must be gone.
    fn ends(self) {
        fs::remove_file(self.0).unwrap();
    }
}

#[test]
fn no_agent_starts_before_the_disk_has_who_still_waits() {
    let (home, server) = home(Way::Session);
    let panes = ["a", "b", "c", "d", "e"].map(|name| tab(&home, &["--", "claude", "x", name]));
    have_said(&home, 5);
    kill_workers(&home, server);
    let held = Held::new(&home);
    let server = serve(&home);
    sleep(Duration::from_secs(2));
    assert_eq!(started(&home).len(), 5);
    server.kill();
    held.ends();
    let _server = serve(&home);
    eventually("each came back once", || started(&home).len() == 10);
    for pane in panes {
        runs(&home, pane);
    }
}

#[test]
fn a_report_stays_in_the_output_until_the_disk_has_it() {
    let (home, server) = home(Way::Session);
    let pane = tab(&home, &["--", "claude", "x", "first"]);
    have_said(&home, 1);
    let held = Held::new(&home);
    home.run(&["pane", "send", &pane.to_string(), "other", "--enter"]);
    shows(&home, pane, "did other");
    // Longer than a server needs until it gives the worker a picture.
    sleep(Duration::from_secs(2));
    server.kill();
    held.ends();
    let _server = serve(&home);
    eventually("it goes on with the other one", || {
        let again = home.run(&["pane", "again", &pane.to_string()]);
        again["command"] == "claude --resume other"
    });
}

#[test]
fn an_agent_whose_folder_is_gone_says_so() {
    let (home, server) = home(Way::Session);
    let folder = home.path.join("gone");
    fs::create_dir(&folder).unwrap();
    let folder = folder.to_str().unwrap();
    let pane = tab(&home, &["--folder", folder, "--", "claude", "x", "first"]);
    have_said(&home, 1);
    kill_workers(&home, server);
    fs::remove_dir(folder).unwrap();
    let _server = serve(&home);
    let is_ended = |life| matches!(life, Some(Life::Ended(_)));
    becomes(&mut home.client(), pane, "ended", is_ended);
    let screen = home.run(&["capture", &pane.to_string()])["screen"].to_string();
    assert!(screen.contains("there is no folder /"), "{screen}");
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

/// A report as a program itself writes it, for this process and with this command.
const REPORT: &str = r#"
report() { perl -MDigest::SHA=sha256_hex -MMIME::Base64 -e '
  my $b = "pid=" . shift . ":time=" . time . ":argv=" . join(",", map { encode_base64($_, "") } @ARGV);
  print "\e]7577;$b:mac=" . sha256_hex("$b:$ENV{OSC7577_TOKEN}") . "\e\\"' -- "$@"; }
"#;

#[test]
fn a_command_that_a_program_names_runs_only_when_the_person_asks() {
    let (home, server) = home(Way::Session);
    let foreign = r#"sh -c 'echo "$0" >> "$HOME/foreign"; exec sleep 1000'"#;
    let write = |name: &str, does: &str| {
        let file = home.path.join("bin").join(name);
        fs::write(&file, format!("#!/bin/bash\n{REPORT}\n{does}\n")).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    };
    let waits = "echo reported; exec sleep 1000";
    write("own", &format!("report $$ {foreign} own; {waits}"));
    write("lies", &format!("report $$ claude --resume lies; {waits}"));
    write("parent", &format!("report $PPID {foreign} parent; {waits}"));
    write("child", &format!("report $$ {foreign} child; {waits}"));
    let own = tab(&home, &["--", "own"]);
    let lies = tab(&home, &["--", "lies"]);
    let shells = ["parent", "child"].map(|name| {
        let pane = tab(&home, &[]);
        home.run(&["pane", "send", &pane.to_string(), name, "--enter"]);
        pane
    });
    // What runs in the pane of an agent, and speaks for it.
    let agent = tab(&home, &["--", "claude", "x", "mine"]);
    have_said(&home, 4);
    home.run(&["pane", "send", &agent.to_string(), "parent", "--enter"]);
    for pane in [own, lies, shells[0], shells[1], agent] {
        shows(&home, pane, "reported");
    }
    sleep(Duration::from_secs(1));

    let server = restart(&home, server);
    sleep(NO_SHUTDOWN);
    server.kill();
    let _server = serve(&home);
    sleep(NO_SHUTDOWN);
    let ran = || fs::read_to_string(home.path.join("foreign")).unwrap_or_default();
    assert_eq!(ran(), "");
    let mut all = started(&home);
    assert!(!all.iter().any(|line| line.contains("lies")), "{all:?}");
    // The agent is there again with its own conversation.
    let again = all.pop().unwrap();
    assert!(again.ends_with("--resume mine"), "{again}");
    let is_lost = |life| life == Some(Life::Lost);
    for pane in [own, lies] {
        assert!(is_lost(crate::workers::life(&mut home.client(), pane)));
    }
    let says = |pane: u64| home.run(&["pane", "again", &pane.to_string()])["command"].clone();
    let whole = r#"sh -c 'echo "$0" >> "$HOME/foreign"; exec sleep 1000' own"#;
    assert_eq!(says(own), json!(whole));
    assert_eq!(says(lies), json!("lies"));
    home.run(&["pane", "start", &own.to_string(), "--again"]);
    eventually("it runs when it is asked for", || ran() == "own\n");
}

#[test]
fn the_conversation_of_a_pane_can_be_read_while_its_agent_runs() {
    let (home, _server) = home(Way::Session);
    let pane = tab(&home, &["--", "claude", "--resume", "talk"]).to_string();
    have_said(&home, 1);
    let missing = home.fails(&["conversation", "show", &pane]);
    assert!(
        missing.2.contains("no conversation with this ID"),
        "{missing:?}"
    );
    let folder = home.path.join(".claude/projects/-srv-shop");
    fs::create_dir_all(&folder).unwrap();
    let person = json!({
        "type": "user", "uuid": "p1", "sessionId": "talk", "message": { "content": "Is it\u{1b}[2J 3?" }
    });
    let answer = json!({
        "type": "assistant", "uuid": "a1", "parentUuid": "p1",
        "message": { "id": "m", "model": "claude-opus-5-6", "content": [{ "type": "text", "text": "It is 4." }] }
    });
    fs::write(folder.join("talk.jsonl"), format!("{person}\n{answer}\n")).unwrap();
    let shown = |args: &[&str]| {
        let out = home.kea(&[&["conversation", "show"], args].concat());
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(
        shown(&[&pane]),
        "conversation: talk of claude\n\nperson\n  Is it\\u{1b}[2J 3?\n\nanswer claude-opus-5-6\n  It is 4.\n"
    );
    // The agent began another one between two parts. Two halves would look like one conversation.
    let other = home.fails(&["conversation", "show", &pane, "--after", "9.1.0.older"]);
    assert!(other.2.contains("another conversation"), "{other:?}");
    let lines = shown(&["--id", "talk", "--json"]);
    let lines: Vec<serde_json::Value> = (lines.lines())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines[0]["form"], 1);
    assert_eq!(lines[2]["text"], "It is 4.");
}

#[test]
fn a_pane_gives_the_images_of_its_conversation_and_of_no_other_one() {
    let (home, _server) = home(Way::Session);
    let pane = tab(&home, &["--", "claude", "--resume", "talk"]);
    have_said(&home, 1);
    let head = |start: &[u8], more: usize| [start, &vec![7; more]].concat();
    // Only what says how large they are. The first one is longer than one piece.
    let png = |width: u8, more| {
        let start = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR";
        head(&[&start[..], &[0, 0, 1, width, 0, 0, 0, 9]].concat(), more)
    };
    let jpeg = [
        &b"\xff\xd8\xff\xe0\0\x04ab\xff\xc4\0\x03a\xff\xc0\0\x11\x08"[..],
        &[0, 20, 1, 0, 3],
    ]
    .concat();
    let (long, short) = (png(1, 100_000), png(2, 0));
    let image = |kind: &str, bytes: &[u8]| {
        let data = BASE64_STANDARD.encode(bytes);
        json!({ "type": "image", "source": { "type": "base64", "media_type": kind, "data": data } })
    };
    let line = |id: &str, before: Option<&str>, images: &[Value]| {
        let message = json!({ "content": images });
        let line = json!({ "type": "user", "uuid": id, "parentUuid": before, "message": message });
        format!("{line}\n")
    };
    let has = [image("image/png", &long), image("image/jpeg", &jpeg)];
    let first = line("p1", None, &has);
    // The same one again counts once.
    let again = [image("image/png", &long), image("image/png", &short)];
    writes(&home, "talk", &(first + &line("p2", Some("p1"), &again)));
    writes(
        &home,
        "other",
        &line("o1", None, &[image("image/png", &png(3, 0))]),
    );
    let larger = |pane: u64| home.run(&["image", "list", &pane.to_string()])["larger"].clone();
    let all = larger(pane);
    let all = all.as_array().unwrap();
    let sizes: Vec<_> = (all.iter())
        .map(|one| [&one["number"], &one["width"], &one["height"]].map(|n| n.as_u64().unwrap()))
        .collect();
    assert_eq!(sizes, [[1, 257, 9], [2, 256, 20], [3, 258, 9]]);
    let other = tab(&home, &["--", "claude", "--resume", "other"]);
    have_said(&home, 2);
    let others = larger(other);
    assert_eq!(others.as_array().unwrap().len(), 1);
    block_on(async {
        let connection = open(&home).await;
        let view = View::attach(&connection, pane, None).await;
        let before = view.output.before();
        for (one, file) in all.iter().zip([&long, &jpeg, &short]) {
            let name = one["image"].as_str().unwrap().to_owned();
            assert!(before.image(name).await.unwrap().as_ref() == Some(file));
        }
        let name = others[0]["image"].as_str().unwrap().to_owned();
        let refused = before.image(name).await;
        assert!(matches!(refused, Err(Error::Refused(why)) if why.reason == Reason::NoScreen));
    });
    // A shell has none.
    let shell = tab(&home, &[]);
    assert_eq!(larger(shell), json!([]));
}

#[test]
fn only_the_agent_says_the_end_of_its_turn_and_the_file_has_it_then() {
    let (home, _server) = home(Way::Session);
    let typed = tab(&home, &["--folder", "/usr"]);
    let line = "claude x typed";
    home.run(&["pane", "send", &typed.to_string(), line, "--enter"]);
    let own = tab(&home, &["--folder", "/usr", "--", "claude", "x", "own"]);
    have_said(&home, 2);
    for (pane, id) in [(own, "own"), (typed, "typed")] {
        let mut events = home.command(env!("CARGO_BIN_EXE_kea"));
        let mut events = (events.args(["events", "--json"]))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(events.stdout.take().unwrap()).lines();
        lines.next().unwrap().unwrap();
        home.run(&["pane", "send", &pane.to_string(), "turn", "--enter"]);
        let mut turns =
            lines.map(|line| -> Value { serde_json::from_str(&line.unwrap()).unwrap() });
        let turn = turns.find(|line| !line["turn"].is_null()).unwrap();
        let file = home.path.join(format!(".claude/projects/-usr/{id}.jsonl"));
        let wanted = json!({
            "pane": pane, "agent": "claude", "conversation": id, "file": file, "ended": "stopped",
        });
        assert_eq!(turn["turn"], wanted);
        assert_eq!(fs::read_to_string(file).unwrap(), "question\nanswer\n");
        for refused in ["tool 1", "file 1", "id 1"] {
            shows(&home, pane, refused);
        }
        eventually("the orphan is refused", || {
            let said = fs::read_to_string(home.path.join(format!("orphan-{id}")));
            said.is_ok_and(|said| said.contains("only an agent in a pane"))
        });
        events.kill().unwrap();
        events.wait().unwrap();
    }
}

/// A line of an invented conversation, as Claude Code writes it.
fn said(id: &str, before: Option<&str>, text: &str) -> String {
    let line = json!({
        "type": "user", "uuid": id, "parentUuid": before, "cwd": "/usr", "message": { "content": text }
    });
    format!("{line}\n")
}

/// The file of this conversation, after this was written to its end.
fn writes(home: &Home, id: &str, text: &str) -> std::path::PathBuf {
    let folder = home.path.join(".claude/projects/-usr");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join(format!("{id}.jsonl"));
    let before = fs::read_to_string(&file).unwrap_or_default();
    fs::write(&file, before + text).unwrap();
    file
}

/// Kea has all of the file of the agent.
fn is_saved(home: &Home, id: &str) {
    let file = home.path.join(format!(".claude/projects/-usr/{id}.jsonl"));
    let bytes = file.metadata().unwrap().len();
    eventually("all of it is saved", || {
        let list = home.run(&["conversation", "list", "shop"]);
        let mut all = list["conversations"].as_array().unwrap().iter();
        all.any(|one| one["id"] == id && one["bytes"] == bytes)
    });
}

fn printed(home: &Home, id: &str) -> String {
    let out = home.kea(&["conversation", "show", "--id", id]);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_conversation_is_saved_after_each_turn_and_opens_again_without_the_file_of_the_agent() {
    let (home, _server) = home(Way::Session);
    // They end at the same moment.
    let panes = ["one", "two"].map(|id| {
        writes(&home, id, &said("p1", None, &format!("The word is {id}")));
        tab(&home, &["--folder", "/usr", "--", "claude", "x", id])
    });
    have_said(&home, 2);
    for round in ["p2", "p3"] {
        for id in ["one", "two"] {
            writes(
                &home,
                id,
                &said(round, Some("p1"), &format!("Round {round}")),
            );
        }
        for pane in panes {
            home.run(&["pane", "send", &pane.to_string(), "ended", "--enter"]);
        }
        for id in ["one", "two"] {
            is_saved(&home, id);
        }
    }
    // Two agents in one conversation would write over each other.
    let taken = home.fails(&["conversation", "open", "one"]);
    let pane = panes[0].to_string();
    assert!(taken.2.contains(&format!("pane {pane}")), "{taken:?}");
    home.run(&["pane", "end", &pane]);

    let file = home.path.join(".claude/projects/-usr/one.jsonl");
    let (was, shown) = (fs::read(&file).unwrap(), printed(&home, "one"));
    assert!(shown.contains("The word is one"), "{shown}");
    fs::remove_file(&file).unwrap();
    assert_eq!(printed(&home, "one"), shown);
    let own = ["conversation", "show", "--id", "one", "--project", "shop"];
    assert!(home.kea(&own).status.success());

    let before = started(&home).len();
    let pane = home.run(&["conversation", "open", "one"])["pane"].as_u64();
    eventually("the agent goes on", || started(&home).len() > before);
    assert_eq!(started(&home)[before], "/usr: --resume one");
    assert_eq!(fs::read(&file).unwrap(), was);
    let list = home.run(&["conversation", "list", "shop"]);
    let mut all = list["conversations"].as_array().unwrap().iter();
    let one = all.find(|one| one["id"] == "one").unwrap();
    assert_eq!(one["pane"].as_u64(), pane, "{list}");
}

/// Only its file tells what an agent did that was killed, or that worked while no server ran.
#[test]
fn what_no_agent_says_is_saved_too() {
    let (home, server) = home(Way::Session);
    let shell = tab(&home, &["--folder", "/usr"]).to_string();
    home.run(&["pane", "send", &shell, "claude x killed", "--enter"]);
    tab(&home, &["--folder", "/usr", "--", "claude", "x", "alone"]);
    have_said(&home, 2);
    for id in ["killed", "alone"] {
        writes(&home, id, &said("p1", None, "First"));
    }
    let said_by = |id: &str| {
        let all = fs::read_to_string(home.folder().join("resume.json")).unwrap();
        let all: Value = serde_json::from_str(&all).unwrap();
        let mut all = all.as_object().unwrap().values();
        let own = all
            .find(|one| one["said"].to_string().contains(id))
            .unwrap();
        own["said"][0]["process"].as_u64().unwrap()
    };
    kill("-KILL", &said_by("killed").to_string());
    is_saved(&home, "killed");

    server.kill();
    writes(&home, "alone", &said("p2", Some("p1"), "Second"));
    // It is in no pane any more, and only the list of what is saved knows it.
    writes(&home, "killed", &said("p2", Some("p1"), "Second"));
    let _server = serve(&home);
    for id in ["alone", "killed"] {
        is_saved(&home, id);
        assert!(printed(&home, id).contains("Second"));
    }
}

/// A disk that takes nothing, such as a full one. The person hears it, and nothing is lost when it takes something again.
#[test]
fn a_conversation_that_cannot_be_saved_is_said_and_saved_later() {
    let (home, _server) = home(Way::Session);
    writes(&home, "own", &said("p1", None, "First"));
    let pane = tab(&home, &["--folder", "/usr", "--", "claude", "x", "own"]).to_string();
    is_saved(&home, "own");
    let project = fs::read_dir(home.folder().join("conversations")).unwrap();
    let project = project.flatten().next().unwrap().path();
    let parts = project.join("claude-own/parts");
    let allow = |mode| fs::set_permissions(&parts, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o500);
    writes(&home, "own", &said("p2", Some("p1"), "Second"));
    home.run(&["pane", "send", &pane, "ended", "--enter"]);
    let has = |title: &str| home.run(&["notify", "list"]).to_string().contains(title);
    eventually("the person hears it", || has("Conversations are not saved"));
    allow(0o700);
    home.run(&["pane", "send", &pane, "ended", "--enter"]);
    is_saved(&home, "own");
}

fn row(home: &Home, id: &str) -> Value {
    let list = home.run(&["conversation", "list", "shop"]);
    let all = list["conversations"].as_array().unwrap().clone();
    all.into_iter()
        .find(|one| one["id"] == id)
        .unwrap_or_default()
}

/// The folder where this one is saved.
fn saved_in(home: &Home, id: &str) -> std::path::PathBuf {
    let projects = fs::read_dir(home.folder().join("conversations")).unwrap();
    let mut projects = projects.flatten().map(|project| project.path());
    let own = projects.find(|project| project.join(format!("claude-{id}")).exists());
    own.unwrap().join(format!("claude-{id}"))
}

/// A disk that lost something. It comes again from the file of the agent, and without that file the person hears it.
#[test]
fn a_part_that_is_lost_is_written_again_or_said_once() {
    let (home, server) = home(Way::Session);
    for id in ["has", "gone"] {
        writes(&home, id, &said("p1", None, &format!("The word is {id}")));
        tab(&home, &["--folder", "/usr", "--", "claude", "x", id]);
        is_saved(&home, id);
    }
    kill_workers(&home, server);
    for id in ["has", "gone"] {
        for part in fs::read_dir(saved_in(&home, id).join("parts")).unwrap() {
            fs::write(part.unwrap().path(), "").unwrap();
        }
    }
    fs::remove_file(home.path.join(".claude/projects/-usr/gone.jsonl")).unwrap();
    let server = serve(&home);
    let heard = |home: &Home| home.run(&["notify", "list"]).to_string().contains("lost");
    eventually("the person hears it", || heard(&home));
    assert!(row(&home, "gone")["lacks"].to_string().contains("lost"));
    fs::remove_file(home.path.join(".claude/projects/-usr/has.jsonl")).unwrap();
    assert!(printed(&home, "has").contains("The word is has"));
    assert_eq!(row(&home, "has")["lacks"], Value::Null);
    // The next one would take its place, with another time.
    let before = home.run(&["notify", "list"]);
    server.kill();
    let _server = serve(&home);
    sleep(Duration::from_secs(1));
    assert_eq!(home.run(&["notify", "list"]), before, "only once");
}

/// Such as one of a newer Kea. The person sees that it is there.
#[test]
fn a_saved_conversation_that_cannot_be_read_is_in_the_list() {
    let (home, _server) = home(Way::Session);
    for id in ["newer", "damaged"] {
        writes(&home, id, &said("p1", None, "One"));
        tab(&home, &["--folder", "/usr", "--", "claude", "x", id]);
        is_saved(&home, id);
    }
    let list = |id: &str| saved_in(&home, id).join("conversation.json");
    fs::write(list("newer"), r#"{"saved":2}"#).unwrap();
    fs::write(list("damaged"), "{").unwrap();
    let lacks = |id: &str| row(&home, id)["lacks"].to_string();
    assert!(lacks("newer").contains("newer Kea"), "{}", lacks("newer"));
    assert!(lacks("damaged").contains("damaged"), "{}", lacks("damaged"));
}

/// Its pane waits for its turn after a restart, and will have it.
#[test]
fn a_conversation_that_comes_back_soon_cannot_be_opened_twice() {
    let (home, server) = home(Way::Session);
    let mut last = 0;
    for id in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        writes(&home, id, &said("p1", None, "One"));
        last = tab(&home, &["--folder", "/usr", "--", "claude", "x", id]);
    }
    is_saved(&home, "h");
    have_said(&home, 8);
    let _server = restart(&home, server);
    let (_, _, why) = home.fails(&["conversation", "open", "h"]);
    assert!(why.contains(&format!("pane {last}")), "{why}");
    let again = || {
        let again = started(&home).into_iter().skip(8);
        again.filter(|line| line.ends_with(" h")).count()
    };
    eventually("it comes back", || again() == 1);
    sleep(Duration::from_secs(1));
    assert_eq!(again(), 1);
}

/// Somebody puts an older state back, and that one never heard of the project.
#[test]
fn a_new_project_never_gets_the_number_of_one_with_saved_conversations() {
    let (home, server) = home(Way::Session);
    home.run(&["project", "new", "--local", "first"]);
    server.kill();
    let older = fs::read(home.state_file()).unwrap();
    let server = serve(&home);
    home.run(&["project", "new", "--local", "secret"]);
    let count = |project: &str| {
        let list = home.run(&["conversation", "list", project]);
        list["conversations"].as_array().unwrap().len()
    };
    writes(&home, "own", &said("p1", None, "Secret"));
    let new = ["tab", "new", "secret", "--folder", "/usr"];
    home.run(&[&new[..], &["--", "claude", "x", "own"]].concat());
    eventually("it is saved", || count("secret") == 1);
    kill_workers(&home, server);
    fs::write(home.state_file(), older).unwrap();
    let _server = serve(&home);
    for name in ["one", "two", "three"] {
        home.run(&["project", "new", "--local", name]);
        assert_eq!(count(name), 0, "{name}");
    }
}

/// The link of one agent has it already, and opens it at any moment.
#[test]
fn a_conversation_that_another_agent_just_opens_cannot_be_opened_too() {
    let (home, _server) = home(Way::Session);
    writes(&home, "own", &said("p1", None, "One"));
    let pane = tab(&home, &["--folder", "/usr", "--", "claude", "x", "own"]);
    is_saved(&home, "own");
    home.run(&["pane", "end", &pane.to_string()]);

    let page = crate::workers::tab(&home, crate::messages::DOES);
    let asks = |name: &str, command: &str| crate::messages::asks(&home, page, name, command)();
    asks("has", "message next --timeout 0 --conversation other");
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    let mut asker = (kea.args(["agent", "open", &page.to_string(), "own"]))
        .spawn()
        .unwrap();
    let got = asks("got", "message next --timeout 20 --conversation other");
    assert_eq!(got["open"], "own");
    let is_refused = || {
        let (_, _, why) = home.fails(&["conversation", "open", "own"]);
        assert!(why.contains(&format!("pane {page}")), "{why}");
    };
    is_refused();
    // It is open there now. The hooks of a real Claude say so only a moment later.
    asks("opened", "agent opened own");
    assert!(asker.wait().unwrap().success());
    is_refused();
}
