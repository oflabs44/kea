//! Drives a real server from outside: through the command line, and through its socket.

mod client;

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;

use kea_protocol::client::{Ask, FromServer, VERSIONS};
use kea_protocol::hello::Versions;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Axis, Layout, Pane, State};
use kea_protocol::text::Text;
use serde_json::{Value, json};

use client::{Copy, Home, Server, eventually};

/// Every pane, and a check of all that a layout promises.
fn panes(layout: &Layout, outer: Option<Axis>) -> Vec<&Pane> {
    match layout {
        Layout::Pane(pane) => vec![pane],
        Layout::Split { axis, parts } => {
            assert_ne!(outer, Some(*axis), "a split in a split along the same axis");
            assert!(parts.len() >= 2 && parts.iter().all(|part| part.share > 0));
            let whole: u32 = parts.iter().map(|part| u32::from(part.share)).sum();
            assert_eq!(whole, 10_000);
            (parts.iter())
                .flat_map(|part| panes(&part.layout, Some(*axis)))
                .collect()
        }
    }
}

fn pane_ids(state: &State) -> BTreeSet<u64> {
    let tabs = state.projects.iter().flat_map(|project| &project.tabs);
    let panes = tabs.flat_map(|tab| panes(&tab.layout, None));
    panes.map(|pane| pane.id.0).collect()
}

/// The shares and panes of a layout, short enough to compare.
fn short(layout: &Layout) -> String {
    match layout {
        Layout::Pane(pane) => pane.id.0.to_string(),
        Layout::Split { axis, parts } => {
            let parts: Vec<_> = (parts.iter())
                .map(|part| format!("{}:{}", part.share, short(&part.layout)))
                .collect();
            format!("{axis:?}({})", parts.join(" "))
        }
    }
}

// ---- Commands ----

#[test]
fn a_person_makes_a_project_and_arranges_its_panes() {
    let home = Home::new();
    let server = home.serve();
    fs::create_dir(home.path.join("shop")).unwrap();
    assert_eq!(
        home.call(&["project", "new", "shop", "--folder", "shop/"]),
        json!({"project": 1})
    );
    assert_eq!(
        home.call(&["tab", "new", "shop", "--name=work"]),
        json!({"tab": 2, "pane": 3})
    );
    // By position, by name, in one word, and with the option in front.
    home.call(&["pane", "split", "3", "right"]);
    home.call(&[
        "pane.split",
        "--direction",
        "down",
        "--pane=3",
        "--folder",
        "/srv",
    ]);
    home.call(&["--profile", "dev", "pane", "split", "5", "left"]);

    let mut client = server.client();
    let state = client.state();
    let project = &state.projects[0];
    // The command line made it absolute. On macOS, `/tmp` is a link.
    let path = fs::canonicalize(home.path.join("shop")).unwrap();
    let path = Text::from(path.into_os_string());
    assert_eq!(project.folders, std::slice::from_ref(&path));
    let layout = &project.tabs[0].layout;
    assert_eq!(
        short(layout),
        "Row(5000:Column(5000:3 5000:Row(5000:6 5000:5)) 5000:4)"
    );
    // A pane takes the folder of the pane that it came from.
    let folders: Vec<_> = panes(layout, None)
        .iter()
        .map(|p| (p.id.0, p.folder.clone()))
        .collect();
    let srv = Text::Utf8("/srv".to_owned());
    assert_eq!(
        folders,
        [(3, path.clone()), (6, srv.clone()), (5, srv), (4, path)]
    );

    // The splits that a closed pane leaves behind go away.
    assert_eq!(
        home.call(&["pane", "close", "3"]),
        json!({"closed": "ended"})
    );
    assert_eq!(
        short(&client.state().projects[0].tabs[0].layout),
        "Row(2500:6 2500:5 5000:4)"
    );
    for pane in ["6", "5", "4"] {
        home.call(&["pane", "close", pane]);
    }
    assert!(
        client.state().projects[0].tabs.is_empty(),
        "a tab goes with its last pane"
    );
    home.call(&["project", "rename", "1", "site"]);
    home.call(&["project", "remove", "site"]);
    assert!(client.state().projects.is_empty());
}

#[test]
fn a_tab_without_any_folder_opens_at_home() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "talk"]);
    home.call(&["tab", "new", "talk"]);
    let state = server.client().state();
    let folder = Text::from(home.path.clone().into_os_string());
    assert_eq!(
        panes(&state.projects[0].tabs[0].layout, None)[0].folder,
        folder
    );
}

#[test]
fn a_command_that_breaks_a_rule_changes_nothing() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    client
        .call("project.new", json!({"name": "shop", "folder": "/a"}))
        .unwrap();
    client.call("project.new", json!({"name": "site"})).unwrap();
    client.call("tab.new", json!({"project": "shop"})).unwrap();
    let before = client.state();

    let long = "x".repeat(201);
    let cases = [
        ("project.new", json!({"name": "shop"}), Reason::NameTaken),
        ("project.new", json!({"name": "42"}), Reason::InvalidParams),
        ("project.new", json!({"name": " "}), Reason::InvalidParams),
        (
            "project.new",
            json!({"name": "a\u{1b}[2J"}),
            Reason::InvalidParams,
        ),
        ("project.new", json!({"name": long}), Reason::InvalidParams),
        (
            "project.new",
            json!({"name": "x", "folder": "a/b"}),
            Reason::InvalidParams,
        ),
        (
            "project.new",
            json!({"name": "x", "folder": "/a\0"}),
            Reason::InvalidParams,
        ),
        ("project.new", json!({"nam": "x"}), Reason::InvalidParams),
        (
            "project.new",
            json!({"name": "x", "color": "red"}),
            Reason::InvalidParams,
        ),
        (
            "project.rename",
            json!({"project": 2, "name": "shop"}),
            Reason::NameTaken,
        ),
        (
            "project.remove",
            json!({"project": "shop"}),
            Reason::NotEmpty,
        ),
        (
            "project.remove",
            json!({"project": 99}),
            Reason::NoSuchProject,
        ),
        ("tab.new", json!({"project": "nope"}), Reason::NoSuchProject),
        (
            "tab.new",
            json!({"project": "shop", "name": ""}),
            Reason::InvalidParams,
        ),
        (
            "pane.split",
            json!({"pane": 4, "direction": "in"}),
            Reason::InvalidParams,
        ),
        (
            "pane.split",
            json!({"pane": "4", "direction": "up"}),
            Reason::InvalidParams,
        ),
        // The ID of a tab.
        (
            "pane.split",
            json!({"pane": 3, "direction": "up"}),
            Reason::NoSuchPane,
        ),
        ("pane.close", json!({"pane": 99}), Reason::NoSuchPane),
        ("pane.explode", json!({}), Reason::UnknownCommand),
    ];
    for (command, args, reason) in cases {
        let refused = client.call(command, args.clone()).unwrap_err();
        assert_eq!(refused, reason, "{command} {args}");
        assert_eq!(client.state(), before, "{command} {args}");
    }
    // One that changes nothing is done, and no new revision.
    let same = client.call("project.rename", json!({"project": 1, "name": "shop"}));
    assert_eq!(same.unwrap().revision, before.position.revision);
}

/// Splits and closes many panes in an order that is always the same, and keeps a list of its own.
#[test]
fn a_layout_holds_after_any_splits_and_closes() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    client.call("project.new", json!({"name": "shop"})).unwrap();
    let mut open = vec![client.get("tab.new", json!({"project": "shop"}), "pane")];
    let mut random = 1_u64;
    let mut next = |below: usize| {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (random >> 33) as usize % below
    };
    for step in 0..500 {
        let at = next(open.len());
        // First it grows, and then it shrinks.
        if open.len() > 1 && next(100) < if step < 250 { 30 } else { 70 } {
            client
                .call("pane.close", json!({"pane": open.remove(at)}))
                .unwrap();
        } else {
            let direction = ["right", "left", "up", "down"][next(4)];
            let args = json!({"pane": open[at], "direction": direction});
            match client.call("pane.split", args) {
                Ok(split) => open.push(split.result["pane"].as_u64().unwrap()),
                Err(reason) => assert_eq!(reason, Reason::NoRoom),
            }
        }
        assert_eq!(
            pane_ids(&client.state()),
            open.iter().copied().collect(),
            "step {step}"
        );
    }
}

/// JSON has a limit for how deep it can be, and a state above it could never be read again.
#[test]
fn the_deepest_layout_can_still_be_read() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    client.call("project.new", json!({"name": "shop"})).unwrap();
    let mut pane = client.get("tab.new", json!({"project": "shop"}), "pane");
    let mut depth = 0;
    let refused = loop {
        let direction = ["right", "down"][depth % 2];
        match client.call("pane.split", json!({"pane": pane, "direction": direction})) {
            Ok(split) => pane = split.result["pane"].as_u64().unwrap(),
            Err(reason) => break reason,
        }
        depth += 1;
        assert!(depth < 100, "it has no limit");
    };
    assert_eq!(refused, Reason::NoRoom);
    assert_eq!(pane_ids(&client.state()).len(), depth + 1);
    assert_eq!(home.call(&["project", "list"])["projects"][0]["id"], 1);
    server.kill();
    assert_eq!(pane_ids(&home.serve().client().state()).len(), depth + 1);
}

#[test]
fn the_largest_state_still_fits_in_a_message() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    // As bytes, a path takes the most room in JSON.
    let mut folder = vec![255_u8; 4096];
    folder[0] = b'/';
    let refused = (0..1000).find_map(|n| {
        let args = json!({"name": format!("p{n}"), "folder": folder});
        client.call("project.new", args).err()
    });
    assert_eq!(refused, Some(Reason::NoRoom));
    let state = client.state();
    assert!(state.projects.len() > 50);
    let mut copy = Copy::default();
    copy.apply(client.subscribe(None));
    assert_eq!(copy.0, state.projects);
}

#[test]
fn the_command_line_is_made_from_what_the_server_says() {
    let home = Home::new();
    let server = home.serve();
    let help = String::from_utf8(home.kea(&["--help"]).stdout).unwrap();
    let commands = server.client().ask(&Ask::ListCommands {}).unwrap();
    assert_eq!(home.call(&["--help"]), commands);
    let commands = commands["commands"].as_array().unwrap();
    assert!(commands.len() >= 7);
    for command in commands {
        let name = command["name"].as_str().unwrap();
        let described = Ask::DescribeCommand {
            command: name.to_owned(),
        };
        assert_eq!(server.client().ask(&described).unwrap(), *command);
        let words: Vec<_> = name.split('.').chain(["--help"]).collect();
        let own = String::from_utf8(home.kea(&words).stdout).unwrap();
        assert!(own.contains(command["about"].as_str().unwrap()), "{own}");
        let usage = own.lines().find_map(|line| line.strip_prefix("Usage: "));
        assert!(help.contains(usage.unwrap()), "{name}");
    }
}

#[test]
fn a_wrong_use_is_told_before_anything_happens() {
    let home = Home::new();
    let server = home.serve();
    let cases: [(&[&str], &str); 12] = [
        (&["nope"], "'nope'"),
        (&["."], "'.'"),
        (&["pane"], "kea pane split <pane>"),
        (&["pane", "nope"], "kea pane split <pane>"),
        (&["pane", "split", "3"], "<direction>"),
        (&["pane", "split", "x", "up"], "'pane'"),
        (&["pane", "split", "3", "in"], "right|left|up|down"),
        (&["pane", "close", "3", "4"], "'4'"),
        (&["project", "new", "a", "--nope", "b"], "'--nope'"),
        (&["project", "new", "a", "--folder"], "'--folder'"),
        (&["project", "new", "a", "--name", "b"], "'a'"),
        (&["project", "list", "--profile", "../x"], "profile"),
    ];
    for (args, named) in cases {
        let out = home.kea(args);
        let error = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {error}");
        assert!(error.contains(named), "{args:?}: {error}");
    }
    let state = server.client().state();
    assert_eq!(state.position.revision, 0);
    // After `--`, nothing is an option.
    let out = home.kea(&["project", "new", "--", "--name"]);
    assert!(out.status.success());
    assert_eq!(server.client().state().projects[0].name, "--name");
}

#[test]
fn a_command_that_is_refused_has_its_own_exit_code_and_reason() {
    let home = Home::new();
    let _server = home.serve();
    let (code, reason, _) = home.fails(&["pane", "close", "9"]);
    assert_eq!((code, reason.as_str()), (1, "no_such_pane"));
    let (code, reason, _) = home.fails(&["pane", "close"]);
    assert_eq!((code, reason.as_str()), (2, "usage"));
}

// ---- The server of a profile ----

#[test]
fn without_a_server_a_command_says_how_to_start_one() {
    let home = Home::new();
    let (code, reason, why) = home.fails(&["project", "list", "--profile", "try-2"]);
    assert_eq!((code, reason.as_str()), (3, "no_server"));
    assert!(why.contains("kea serve --profile try-2"), "{why}");
    assert!(
        !home.path.join("state").exists(),
        "a command makes no folder"
    );

    // One that was killed leaves its socket.
    home.serve().kill();
    assert!(home.socket().exists());
    assert_eq!(home.fails(&["project", "list"]).0, 3);
    let help = home.kea(&["--help"]);
    assert!(help.status.success() && help.stdout.starts_with(b"Kea"));
}

#[test]
fn each_profile_has_its_own_server() {
    let home = Home::new();
    let _dev = home.serve();
    let mut other = home.command(env!("CARGO_BIN_EXE_kea"));
    other.arg("serve").env("KEA_PROFILE", "other");
    let _other = Server::start(other, home.path.join("state/kea-other/socket"));
    home.call(&["project", "new", "in-dev"]);
    home.call(&["project", "new", "in-other", "--profile", "other"]);

    let names = |args: &[&str], profile: &str| {
        let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
        let out = kea.args(args).env("KEA_PROFILE", profile).output().unwrap();
        let list: Value = serde_json::from_slice(&out.stdout).unwrap();
        list["projects"][0]["name"].as_str().unwrap().to_owned()
    };
    assert_eq!(names(&["project", "list", "--json"], "other"), "in-other");
    // The option wins.
    let args = ["project", "list", "--json", "--profile=dev"];
    assert_eq!(names(&args, "other"), "in-dev");
}

#[test]
fn a_second_server_of_a_profile_does_not_start() {
    let home = Home::new();
    let server = home.serve();
    assert!(home.serve_fails().contains("already has a server"));
    home.call(&["project", "new", "shop"]);
    server.kill();
    // The lock goes with the process, however that ended.
    assert_eq!(home.serve().client().state().projects.len(), 1);
}

#[test]
fn other_users_cannot_look_into_the_folder() {
    let home = Home::new();
    let server = home.serve();
    let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(home.folder()), 0o700);
    assert_eq!(mode(home.socket()), 0o600);
    assert_eq!(mode(home.state_file()), 0o600);
    server.kill();
    fs::set_permissions(home.folder(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(home.serve_fails().contains("0700"));
}

#[test]
fn a_path_that_is_too_long_for_a_socket_is_told() {
    let home = Home::new();
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    let long = home.path.join("x".repeat(100));
    let out = kea
        .arg("serve")
        .env("XDG_STATE_HOME", long)
        .output()
        .unwrap();
    let error = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(error.contains("too long for a socket"), "{error}");
}

/// A shell can leave one open, such as a lock. A program that the server starts later would keep it.
#[cfg(target_os = "linux")]
#[test]
fn the_server_passes_on_no_descriptor() {
    let home = Home::new();
    let mut shell = home.command("sh");
    let script = r#"exec 7</dev/null 8>&1; exec "$0" serve"#;
    shell.args(["-c", script, env!("CARGO_BIN_EXE_kea")]);
    let server = Server::start(shell, home.socket());
    let _client = server.client();
    let process = format!("/proc/{}/fdinfo", server.process.id());
    let mut seen = BTreeSet::new();
    for entry in fs::read_dir(process).unwrap() {
        let path = entry.unwrap().path();
        let fd: u32 = path.file_name().unwrap().to_str().unwrap().parse().unwrap();
        let info = fs::read_to_string(&path).unwrap();
        let flags = info
            .lines()
            .find_map(|line| line.strip_prefix("flags:"))
            .unwrap();
        let flags = u32::from_str_radix(flags.trim(), 8).unwrap();
        // `O_CLOEXEC`
        assert!(
            fd <= 2 || flags & 0o2_000_000 != 0,
            "{fd} would be passed on"
        );
        seen.insert(fd);
    }
    assert!(seen.contains(&7) && seen.contains(&8), "{seen:?}");
}

// ---- The state on disk ----

#[test]
fn a_new_server_finds_everything_again() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "shop", "--folder", "/a"]);
    home.call(&["tab", "new", "shop"]);
    home.call(&["pane", "split", "3", "up"]);
    home.call(&["pane", "close", "4"]);
    let mut client = server.client();
    let (machine, before) = (client.machine.clone(), client.state());
    server.kill();

    let server = home.serve();
    let mut client = server.client();
    let after = client.state();
    assert_eq!(client.machine, machine);
    assert_eq!(after.projects, before.projects);
    assert_eq!(after.position.revision, before.position.revision);
    assert_ne!(after.position.run, before.position.run);
    // Not 4 again, which somebody can still have.
    assert_eq!(home.call(&["pane", "split", "3", "up"]), json!({"pane": 5}));
}

/// What a command answered is on disk, whenever the server ends.
#[test]
fn a_server_that_is_killed_while_it_writes_loses_nothing_that_it_answered() {
    let home = Home::new();
    let mut answered = 0;
    for round in 0..15 {
        let server = home.serve();
        let mut client = server.client();
        let found = client.state().projects.len();
        // The last one can be there without its answer.
        assert!(
            found == answered || found == answered + 1,
            "{found}, not {answered}"
        );
        answered = found;
        let writer = std::thread::spawn(move || {
            let mut done = 0_usize;
            loop {
                let args = json!({"name": format!("p{round}-{done}")});
                let command = "project.new".to_owned();
                let args = args.as_object().unwrap().clone();
                let id = kea_protocol::client::RequestId::Number(done as u64);
                let ask = Ask::CallCommand { command, args }.encode(&id).unwrap();
                if std::io::Write::write_all(&mut client.stream, &ask).is_err() {
                    return done;
                }
                let mut buffer = Vec::new();
                match kea_protocol::frame::read(&mut client.stream, &mut buffer) {
                    Ok(Some(_)) => done += 1,
                    _ => return done,
                }
            }
        });
        // After a different number of writes each time, and in the middle of one.
        let more = found + 3 + round;
        let mut watcher = server.client();
        eventually("the writer writes", || {
            watcher.state().projects.len() >= more
        });
        server.kill();
        answered += writer.join().unwrap();
        serde_json::from_slice::<Value>(&fs::read(home.state_file()).unwrap()).unwrap();
    }
}

#[test]
fn half_a_new_file_does_not_matter() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "shop"]);
    server.kill();
    fs::write(
        home.folder().join("state.json.new"),
        r#"{"version":1,"mach"#,
    )
    .unwrap();
    assert_eq!(home.serve().client().state().projects.len(), 1);
}

#[test]
fn a_state_that_cannot_be_used_stops_the_server_and_stays() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "shop"]);
    home.call(&["project", "new", "site"]);
    server.kill();
    let good = fs::read_to_string(home.state_file()).unwrap();
    let cases = [
        (good[..good.len() / 2].to_owned(), "broken"),
        (String::new(), "broken"),
        (good.replace("\"version\":1", "\"version\":2"), "version 2"),
        (good.replace("\"site\"", "\"shop\""), "rule"),
        (good.replace("\"id\":2", "\"id\":1"), "rule"),
        (good.replace("\"next_id\":3", "\"next_id\":2"), "rule"),
    ];
    for (bad, why) in cases {
        assert_ne!(bad, good);
        fs::write(home.state_file(), &bad).unwrap();
        let error = home.serve_fails();
        let file = home.state_file().display().to_string();
        assert!(error.contains(why) && error.contains(&file), "{error}");
        assert!(error.contains("move it away"), "{error}");
        assert_eq!(fs::read_to_string(home.state_file()).unwrap(), bad);
    }
    fs::write(home.state_file(), good).unwrap();
    assert_eq!(home.serve().client().state().projects.len(), 2);
}

#[test]
fn a_disk_that_takes_nothing_is_told_and_tried_again() {
    let home = Home::new();
    let server = home.serve();
    // In the way of the new file.
    let block = home.folder().join("state.json.new");
    fs::create_dir(&block).unwrap();
    let out = home.kea(&["project", "new", "shop"]);
    assert!(out.status.success(), "it is done, only not saved");
    assert_eq!(out.stdout, b"project: 1\n");
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("cannot write")
    );
    fs::remove_dir(&block).unwrap();
    // Also without another change.
    eventually("the server saves it", || {
        fs::read_to_string(home.state_file())
            .unwrap()
            .contains("shop")
    });
    assert!(
        server
            .client()
            .call("project.new", json!({"name": "b"}))
            .unwrap()
            .saved
    );
}

// ---- Events ----

#[test]
fn a_client_that_was_away_gets_what_changed() {
    let home = Home::new();
    let server = home.serve();
    let mut agent = server.client();
    for name in ["a", "b", "c"] {
        agent.call("project.new", json!({"name": name})).unwrap();
    }
    let mut copy = Copy::default();
    let mut away = server.client();
    let first = away.subscribe(None);
    let seen = first.position.clone();
    copy.apply(first);
    assert_eq!(copy.0, agent.state().projects);
    drop(away);

    agent
        .call("project.remove", json!({"project": "a"}))
        .unwrap();
    agent.call("tab.new", json!({"project": "c"})).unwrap();
    agent.call("project.new", json!({"name": "d"})).unwrap();
    let mut back = server.client();
    let changed = back.subscribe(Some(seen.clone()));
    let names: Vec<_> = changed.changed.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["c", "d"], "only what is new");
    let now = changed.position.clone();
    copy.apply(changed);
    assert_eq!(copy.0, agent.state().projects);

    // From here on, each change comes by itself.
    agent
        .call("project.rename", json!({"project": "b", "name": "e"}))
        .unwrap();
    copy.apply(back.changed());
    assert_eq!(copy.0, agent.state().projects);
    // One that missed nothing hears so at once.
    let state = agent.state();
    let nothing = server.client().subscribe(Some(state.position.clone()));
    assert!(nothing.changed.is_empty() && nothing.projects.len() == 3);
    assert_eq!(nothing.position, state.position);

    // The revisions of another run say nothing, also when the numbers fit.
    server.kill();
    let server = home.serve();
    for after in [seen, now, state.position] {
        assert_eq!(server.client().subscribe(Some(after)).changed.len(), 3);
    }
}

#[test]
fn nothing_waits_for_a_client_that_does_not_read() {
    let home = Home::new();
    let server = home.serve();
    let mut agent = server.client();
    let folder = format!("/{}", "x".repeat(4000));
    agent
        .call("project.new", json!({"name": "shop", "folder": folder}))
        .unwrap();
    let mut slow = server.client();
    let mut copy = Copy::default();
    copy.apply(slow.subscribe(None));
    // Far more than the socket holds.
    const CHANGES: usize = 1000;
    for n in 0..CHANGES {
        let args = json!({"project": 1, "name": format!("shop {n}")});
        agent.call("project.rename", args).unwrap();
    }
    let end = agent.state();
    let mut events = 0;
    let mut at = 0;
    while at < end.position.revision {
        let changed = slow.changed();
        assert!(changed.position.revision > at, "never back");
        at = changed.position.revision;
        copy.apply(changed);
        events += 1;
    }
    assert_eq!(copy.0, end.projects);
    assert!(events < CHANGES, "several changes come as one");
}

// ---- A client that misbehaves ----

#[test]
fn a_broken_client_ends_only_its_own_connection() {
    let home = Home::new();
    let server = home.serve();
    let mut good = server.client();

    let before_hello = |bytes: &[u8]| {
        let mut client = server.connect();
        client.send(bytes);
        match client.next() {
            None => {}
            other => panic!("{bytes:?}: {other:?}"),
        }
    };
    before_hello(&[0; 4]);
    before_hello(&[255; 64]);
    before_hello(b"GET / HTTP/1.1\r\n\r\n");
    before_hello(&[0, 0, 0, 3, 1, b'{', b'}']);
    // A request before the hello.
    before_hello(&[0, 0, 0, 3, 2, b'{', b'}']);

    // After the hello, only what breaks the frames or says hello again ends it.
    let mut twice = server.client();
    let hello = br#"{"versions":{"version":1,"oldest":1},"role":"app","build":"x"}"#;
    twice.frame(1, hello);
    assert!(twice.next().is_none());
    let mut lost = server.client();
    lost.send(&[255; 8]);
    assert!(lost.next().is_none());

    let mut odd = server.client();
    let refusals: [(u8, &[u8], Reason); 5] = [
        (2, b"{", Reason::ParseError),
        (2, b"[]", Reason::InvalidRequest),
        (9, b"x", Reason::UnknownMessage),
        (
            2,
            br#"{"jsonrpc":"2.0","id":"x","method":"panes.fly"}"#,
            Reason::UnknownMessage,
        ),
        (
            2,
            br#"{"jsonrpc":"2.0","id":1,"method":"commands.call"}"#,
            Reason::InvalidParams,
        ),
    ];
    for (kind, content, reason) in refusals {
        odd.frame(kind, content);
        match odd.next() {
            Some(FromServer::Refused(refused)) => assert_eq!(refused.reason, reason),
            other => panic!("{reason:?}: {other:?}"),
        }
    }
    // A notification gets no answer: the next one is for the request after it.
    odd.frame(
        2,
        br#"{"jsonrpc":"2.0","method":"commands.call","params":4}"#,
    );
    assert_eq!(odd.state(), good.state());

    // One that goes in the middle of a frame, and one that never says anything.
    server.client().send(&[0, 0, 1, 0, 2, b'{']);
    let mut silent = server.connect();
    good.call("project.new", json!({"name": "shop"})).unwrap();
    silent.stream.set_nonblocking(true).unwrap();
    let read = std::io::Read::read(&mut silent.stream, &mut [0]);
    assert!(read.is_err_and(|e| e.kind() == ErrorKind::WouldBlock));
}

#[test]
fn a_client_with_another_version_is_told() {
    let home = Home::new();
    let server = home.serve();
    let mut newer = server.connect().greeted(Versions::new(9, 8));
    assert_eq!(newer.ask(&Ask::GetState {}), Err(Reason::Version));
    // A newer one that still knows ours is fine.
    let mut fine = server.connect().greeted(Versions::new(9, 1));
    assert!(fine.ask(&Ask::GetState {}).is_ok());
    assert!(
        server
            .connect()
            .greeted(VERSIONS)
            .ask(&Ask::GetState {})
            .is_ok()
    );
}
