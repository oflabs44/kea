//! Drives a real server from outside: through the command line, and through its socket.

mod agent;
mod agents;
mod alone;
mod archive;
mod arrange;
mod attach;
mod call;
mod card;
mod claude;
mod client;
mod closing;
mod cloud;
mod colours;
mod command;
mod comments;
mod conversation;
mod crashes;
mod editor;
mod events;
mod given;
#[path = "../common/guard.rs"]
mod guard;
mod hints;
mod knows;
mod looks;
mod machines;
mod menu;
mod messages;
mod names;
mod notify;
mod orchestrator;
mod own;
mod page;
mod pick;
mod pictures;
mod plugin;
mod projects;
mod pulls;
mod questions;
mod remote;
mod remote_control;
mod removal;
mod restart;
mod resume;
mod review;
#[path = "../common/room.rs"]
mod room;
mod screens;
mod sees;
mod split;
mod strange;
mod streams;
mod talk;
mod tasks;
mod turns;
mod typing;
mod workers;

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::{Duration, Instant};

use kea_client::StateCopy;
use kea_protocol::client::{Ask, FromClient, FromServer, RequestId, VERSIONS, encode_answer};
use kea_protocol::frame;
use kea_protocol::hello::Versions;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Axis, Content, Layout, Pane, Position, State};
use kea_protocol::text::Text;
use serde_json::{Value, json};

use client::{Home, Server, eventually};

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
        home.call(&["project", "new", "--local", "shop", "--folder", "shop/"])["project"],
        json!(1)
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
    home.call(&["project", "remove", "site", "--delete-all-data"]);
    assert!(client.state().projects.is_empty());
}

#[test]
fn a_tab_without_any_folder_opens_at_home() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "--local", "talk"]);
    home.call(&["tab", "new", "talk"]);
    let state = server.client().state();
    let folder = Text::from(home.path.clone().into_os_string());
    assert_eq!(
        panes(&state.projects[0].tabs[0].layout, None)[0].folder,
        folder
    );
}

#[test]
fn a_folder_opens_as_one_project_with_a_tab() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    let mut open = |folder: &str| {
        let opened = client.call("project.open", json!({ "folder": folder }));
        opened.unwrap().result
    };
    let first = open("/a/shop");
    assert_eq!(open("/a/shop/"), first);
    open("/b/shop");
    open("/c/shop");
    open("/2024");
    open("/");
    let state = client.state();
    let names: Vec<_> = (state.projects.iter()).map(|p| &p.name[..]).collect();
    assert_eq!(names, ["shop", "shop 2", "shop 3", "Folder 2024", "/"]);
    assert!(state.projects.iter().all(|project| project.tabs.len() == 1));
    let pane = panes(&state.projects[1].tabs[0].layout, None)[0];
    assert_eq!(pane.folder, Text::Utf8("/b/shop".to_owned()));
    assert_eq!(pane.content, Content::Empty);

    // A project without a tab gets one.
    client
        .call(
            "project.new",
            json!({"local": true, "name": "site", "folder": "/usr"}),
        )
        .unwrap();
    let opened = client.call("project.open", json!({"folder": "/usr"}));
    let state = client.state();
    assert_eq!(state.projects.len(), 6);
    assert_eq!(
        opened.unwrap().result["tab"],
        json!(state.projects[5].tabs[0].id)
    );
}

#[test]
fn a_link_to_a_folder_of_a_project_goes_to_that_project() {
    let home = Home::new();
    let shop = home.path.join("shop");
    let link = home.path.join("link");
    fs::create_dir(&shop).unwrap();
    symlink(&shop, &link).unwrap();
    let server = home.serve();
    let mut client = server.client();
    let mut open = |folder: &Path| {
        let opened = client.call("project.open", json!({ "folder": folder }));
        opened.unwrap().result
    };
    // The name stays as it was given first, whichever that is.
    let first = open(&link);
    assert_eq!(open(&shop), first);
    assert_eq!(open(&link.join("../shop/")), first);
    // Folders that are not there are only the same with the same name.
    assert_ne!(open(&home.path.join("gone")), first);
    let state = client.state();
    assert_eq!(state.projects.len(), 2);
    assert_eq!(state.projects[0].name, "link");
    let given = Text::from(link.into_os_string());
    assert_eq!(state.projects[0].folders, [given]);
}

#[test]
fn a_command_that_breaks_a_rule_changes_nothing() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    client
        .call(
            "project.new",
            json!({"local": true, "name": "shop", "folder": "/usr"}),
        )
        .unwrap();
    client
        .call("project.new", json!({"local": true, "name": "site"}))
        .unwrap();
    client.call("tab.new", json!({"project": "shop"})).unwrap();
    let before = client.state();

    let long = "x".repeat(201);
    let long_path = format!("/{}", "x".repeat(4096));
    let cases = [
        (
            "project.new",
            json!({"local": true, "name": "shop"}),
            Reason::NameTaken,
        ),
        (
            "project.new",
            json!({"local": true, "name": "42"}),
            Reason::InvalidParams,
        ),
        (
            "project.new",
            json!({"local": true, "name": " "}),
            Reason::InvalidParams,
        ),
        (
            "project.new",
            json!({"local": true, "name": "a\u{1b}[2J"}),
            Reason::InvalidParams,
        ),
        (
            "project.new",
            json!({"local": true, "name": long}),
            Reason::InvalidParams,
        ),
        (
            "project.new",
            json!({"local": true, "name": "x", "folder": "a/b"}),
            Reason::InvalidParams,
        ),
        (
            "project.new",
            json!({"local": true, "name": "x", "folder": "/a\0"}),
            Reason::InvalidParams,
        ),
        (
            "project.new",
            json!({"local": true, "name": "x", "folder": long_path}),
            Reason::InvalidParams,
        ),
        (
            "project.new",
            json!({"local": true, "nam": "x"}),
            Reason::InvalidParams,
        ),
        (
            "project.new",
            json!({"local": true, "name": "x", "color": "red"}),
            Reason::InvalidParams,
        ),
        (
            "project.rename",
            json!({"project": 2, "name": "shop"}),
            Reason::NameTaken,
        ),
        (
            "project.remove",
            json!({"delete_all_data": true, "project": "shop"}),
            Reason::NotEmpty,
        ),
        (
            "project.remove",
            json!({"delete_all_data": true, "project": 99}),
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
    client
        .call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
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

/// A close can need more space than a split with too many parts has.
#[test]
fn a_tab_has_a_limit_and_a_full_one_can_still_close_panes() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    client
        .call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
    let mut open = vec![client.get("tab.new", json!({"project": "shop"}), "pane")];
    let mut split = |pane: u64, direction: &str| {
        let args = json!({"pane": pane, "direction": direction});
        let split = client.call("pane.split", args)?;
        Ok(split.result["pane"].as_u64().unwrap())
    };
    // Every pane once in each round, so that none gets too small and no split too deep.
    for direction in ["right", "down"].into_iter().cycle().take(8) {
        for at in 0..open.len() {
            open.push(split(open[at], direction).unwrap());
        }
    }
    assert_eq!(open.len(), 256);
    assert_eq!(split(open[0], "right"), Err(Reason::NoRoom));
    for (closed, pane) in open.iter().enumerate() {
        client.call("pane.close", json!({"pane": pane})).unwrap();
        assert_eq!(pane_ids(&client.state()).len(), 255 - closed);
    }
}

#[test]
fn a_pane_that_is_too_small_is_not_split() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    client
        .call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
    let pane = client.get("tab.new", json!({"project": "shop"}), "pane");
    let right = json!({"pane": pane, "direction": "right"});
    let refused = (0..100).find_map(|_| client.call("pane.split", right.clone()).err());
    assert_eq!(refused, Some(Reason::NoRoom));
    // Half of 157 is less than 1 percent.
    assert_eq!(
        short(&client.state().projects[0].tabs[0].layout),
        "Row(157:3 156:9 312:8 625:7 1250:6 2500:5 5000:4)"
    );
}

/// JSON has a limit for how deep it can be, and a state above it could never be read again.
#[test]
fn the_deepest_layout_can_still_be_read() {
    let home = Home::new();
    let server = home.serve();
    let mut client = server.client();
    client
        .call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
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
        let name = format!("p{n}");
        if let Err(why) = client.call("project.new", json!({"local": true,  "name": name })) {
            return Some(why);
        }
        // Not with `project.new`, which wants a folder that is there.
        client
            .call("folder.add", json!({"project": name, "folder": folder}))
            .err()
    });
    assert_eq!(refused, Some(Reason::NoRoom));
    let state = client.state();
    assert!(state.projects.len() > 50);
    let mut copy = StateCopy::default();
    copy.apply(client.subscribe(None)).unwrap();
    assert_eq!(copy.projects(), state.projects);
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
        // An old name goes on to work, and only its own help shows it.
        let is_old = command["is_old"] == true;
        assert_eq!(help.contains(usage.unwrap()), !is_old, "{name}");
    }
}

#[test]
fn a_wrong_use_is_told_before_anything_happens() {
    let home = Home::new();
    let server = home.serve();
    let cases: [(&[&str], &str); 14] = [
        (&["nope"], "'nope'"),
        (&["."], "'.'"),
        (&["pane"], "kea pane split <pane>"),
        (&["pane", "nope"], "kea pane split <pane>"),
        (&["pane", "split"], "not a pane of Kea"),
        (&["pane", "split", "3", "up", "x"], "'x'"),
        (&["pane", "split", "3", "in"], "right|left|up|down"),
        (&["pane", "split", "3", "--"], "program is missing"),
        (&["split", "3", "claude"], "after '--'"),
        (&["pane", "close", "3", "4"], "'4'"),
        (
            &["project", "new", "--local", "a", "--nope", "b"],
            "'--nope'",
        ),
        (
            &["project", "new", "--local", "a", "--folder"],
            "'--folder'",
        ),
        (&["project", "new", "--local", "a", "--name", "b"], "'a'"),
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
    let out = home.kea(&["project", "new", "--local", "--", "--name"]);
    assert!(out.status.success());
    assert_eq!(server.client().state().projects[0].name, "--name");
}

#[test]
fn a_group_has_a_help_of_its_own() {
    let home = Home::new();
    let _server = home.serve();
    let out = home.kea(&["pane", "--help"]);
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
    assert!(help.contains("kea pane split <pane>") && !help.contains("kea tab"));
    assert_eq!(home.kea(&["nope", "--help"]).status.code(), Some(2));
}

#[test]
fn a_project_whose_name_looks_like_a_number_is_not_mixed_up() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "--local", "first"]);
    home.call(&["project", "new", "--local", "+1"]);
    home.call(&["project", "rename", "+1", "second"]);
    let state = server.client().state();
    let names: Vec<_> = state.projects.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["first", "second"]);
}

#[test]
fn projects_are_shown_for_a_person() {
    let home = Home::new();
    let server = home.serve();
    let show = |args: &[&str]| String::from_utf8(home.kea(args).stdout).unwrap();
    assert_eq!(show(&["project", "list"]), "No projects.\n");
    let mut client = server.client();
    // A folder can have characters that a terminal would obey.
    client
        .call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
    let args = json!({"project": "shop", "folder": "/a\u{1b}[2J"});
    client.call("folder.add", args).unwrap();
    home.call(&["tab", "new", "shop", "--name", "none"]);
    home.call(&["pane", "split", "3", "right"]);
    home.call(&["pane", "split", "4", "down", "--folder", "/b"]);
    home.call(&["tab", "new", "shop"]);
    home.call(&["project", "new", "--local", "a longer name"]);
    assert_eq!(
        show(&["project", "list"]),
        "ID  NAME           TABS  PANES  HIDDEN  FOLDERS\n\
         1   shop              2      4       0  /a\\u{1b}[2J\n\
         8   a longer name     0      0       0\n"
    );
    assert_eq!(
        show(&["project", "show", "shop"]).replace(&home.path.display().to_string(), "~"),
        "project 1: shop\n\
         \x20 folder: /a\\u{1b}[2J\n\
         \x20 notes: ~/kea/shop/README.md\n\
         \x20 tab 2: none\n\
         \x20   left to right:\n\
         \x20     50%  pane 3  empty  /a\\u{1b}[2J\n\
         \x20     50%  top to bottom:\n\
         \x20       50%  pane 4  empty  /a\\u{1b}[2J\n\
         \x20       50%  pane 5  empty  /b\n\
         \x20 tab 6\n\
         \x20   pane 7  empty  /a\\u{1b}[2J\n"
    );
    // For a program, both have everything.
    let list = home.call(&["project", "list"]);
    assert_eq!(list["projects"], json!(client.state().projects));
    let shown = home.call(&["project", "show", "shop"]);
    assert_eq!(shown["project"], list["projects"][0]);
}

/// Answers one client as a newer server would, and gives the commands that it was asked to do.
fn newer_server(home: &Home, commands: &Value, result: &Value) -> Vec<String> {
    let _ = fs::remove_file(home.socket());
    let listener = UnixListener::bind(home.socket()).unwrap();
    let mut asked = Vec::new();
    let (mut stream, _) = listener.accept().unwrap();
    let hello = br#"{"versions":{"version":2,"oldest":1},"role":"server","machine":"0123456789abcdef0123456789abcdef","build":"2"}"#;
    while let Ok(Some(frame)) = frame::read(&mut stream, &mut Vec::new()) {
        let answer = match FromClient::decode(frame).unwrap() {
            FromClient::Hello(_) => {
                let len = u32::try_from(hello.len() + 1).unwrap().to_be_bytes();
                [&len[..], &[1], hello].concat()
            }
            FromClient::Request { id, ask } => match ask {
                Ask::ListCommands {} => encode_answer(&id, &json!({"commands": commands})).unwrap(),
                Ask::CallCommand { command, .. } => {
                    asked.push(command);
                    let called = json!({"revision": 1, "saved": true, "result": result});
                    encode_answer(&id, &called).unwrap()
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        stream.write_all(&answer).unwrap();
    }
    asked
}

#[test]
fn what_a_newer_server_adds_breaks_only_itself() {
    let home = Home::new();
    fs::create_dir_all(home.folder()).unwrap();
    let commands = json!([
        {"name": "pane.run", "about": "Run it", "result": [],
         "args": [{"name": "words", "about": "All after it", "type": "rest", "optional": false}]},
        {"name": "project.show", "about": "Show it", "args": [],
         "result": [{"name": "project", "about": "", "type": "whole_project", "optional": false},
                    {"name": "mood", "about": "", "type": {"moon": 1}, "optional": false}]},
    ]);
    let result = json!({"mood": "fine", "project": {
        "id": 1, "name": "shop", "folders": [], "hidden": [],
        "tabs": [{"id": 2, "name": null,
                  "layout": {"pane": {"id": 3, "folder": "/", "content": {"clock": {}}}}}],
    }});
    let run = |args: &[&str]| {
        std::thread::scope(|scope| {
            let server = scope.spawn(|| newer_server(&home, &commands, &result));
            eventually("it listens", || {
                // Not by connecting: the server takes one client.
                home.socket().exists()
            });
            let out = home.kea(args);
            let _ = fs::remove_file(home.socket());
            let text = |bytes| String::from_utf8(bytes).unwrap();
            let asked = server.join().unwrap();
            (out.status.code(), text(out.stdout), text(out.stderr), asked)
        })
    };
    let (code, out, _, asked) = run(&["project", "show"]);
    assert_eq!((code, asked.len()), (Some(0), 1), "{out}");
    assert!(
        out.contains("pane 3 (this 'kea' does not know what is in it)  /\n"),
        "{out}"
    );
    assert!(out.contains("mood: fine\n"), "{out}");
    let (code, out, ..) = run(&["--help"]);
    assert!(
        code == Some(0) && out.contains("kea pane run <words>"),
        "{out}"
    );
    let (code, _, error, asked) = run(&["pane", "run", "ls"]);
    assert!(code == Some(2) && asked.is_empty(), "{error}");
    assert!(
        error.contains("'words' has a type that this 'kea' does not know"),
        "{error}"
    );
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
    let (code, reason, why) = home.fails(&["server", "show", "--profile", "try-2"]);
    assert_eq!((code, reason.as_str()), (3, "no_server"));
    assert!(why.contains("kea server start --profile try-2"), "{why}");
    assert!(
        !home.path.join("state").exists(),
        "a command makes no folder"
    );

    // One that was killed leaves its socket.
    home.serve().kill();
    assert!(home.socket().exists());
    assert_eq!(home.fails(&["server", "show"]).0, 3);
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
    home.call(&["project", "new", "--local", "in-dev"]);
    home.call(&[
        "project",
        "new",
        "--local",
        "in-other",
        "--profile",
        "other",
    ]);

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
    home.call(&["project", "new", "--local", "shop"]);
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
    shell.args(["-c", script, &home.own_kea()]);
    let server = Server::start(shell, home.socket());
    let _client = server.client();
    let process = format!("/proc/{}/fdinfo", server.process.id());
    let mut seen = BTreeSet::new();
    for entry in fs::read_dir(process).unwrap() {
        let path = entry.unwrap().path();
        let fd: u32 = path.file_name().unwrap().to_str().unwrap().parse().unwrap();
        // The server can have closed it since the list was read.
        let Ok(info) = fs::read_to_string(&path) else {
            continue;
        };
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
    home.call(&["project", "new", "--local", "shop", "--folder", "/usr"]);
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
                let args = json!({"local": true, "name": format!("p{round}-{done}")});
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
    home.call(&["project", "new", "--local", "shop"]);
    server.kill();
    fs::write(
        home.folder().join("state.json.new"),
        r#"{"version":1,"mach"#,
    )
    .unwrap();
    assert_eq!(home.serve().client().state().projects.len(), 1);
}

/// A tab with `count` panes side by side, as in the state file. Its IDs are free ones.
fn wide_tab(count: usize) -> String {
    let parts: Vec<_> = (0..count)
        .map(|n| {
            let share = if n == 0 { 10_000 - (count - 1) } else { 1 };
            let pane = json!({"id": 1000 + n, "folder": "/", "content": "empty"});
            json!({"share": share, "layout": {"pane": pane}})
        })
        .collect();
    let layout = json!({"split": {"axis": "row", "parts": parts}});
    json!({"id": 999, "name": null, "layout": layout}).to_string()
}

/// Different folders of together about `bytes`, as in the state file.
fn many_folders(bytes: usize) -> String {
    let folders: Vec<_> = (0..bytes / 1000)
        .map(|n| format!("/{n}{}", "x".repeat(1000)))
        .collect();
    format!("\"folders\":{}", json!(folders))
}

/// Only a changed file gets there. What the server wrote itself, it can always read again.
#[test]
fn a_server_without_numbers_left_refuses_and_goes_on() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    server.kill();
    let good = fs::read_to_string(home.state_file()).unwrap();
    let highest = 1_u64 << 53;
    for (from, to) in [
        ("\"next_id\":2", format!("\"next_id\":{highest}")),
        ("\"revision\":1", format!("\"revision\":{highest}")),
    ] {
        let last = good.replace(from, &to);
        assert_ne!(last, good);
        fs::write(home.state_file(), last).unwrap();
        let server = home.serve();
        let mut client = server.client();
        let before = client.state();
        let refused = client.call("project.new", json!({"local": true, "name": "b"}));
        assert_eq!(refused.unwrap_err(), Reason::NoRoom);
        assert_eq!(client.state(), before);
    }
}

#[test]
fn a_link_in_the_place_of_the_state_is_refused_and_stays() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    server.kill();
    let real = home.path.join("real.json");
    fs::rename(home.state_file(), &real).unwrap();
    // One that works, and one that leads nowhere.
    for to in [real, home.path.join("nowhere")] {
        symlink(&to, home.state_file()).unwrap();
        let error = home.serve_fails();
        let file = home.state_file().display().to_string();
        assert!(
            error.contains(&file) && error.contains("is a link"),
            "{error}"
        );
        assert_eq!(fs::read_link(home.state_file()).unwrap(), to);
        fs::remove_file(home.state_file()).unwrap();
    }
}

#[test]
fn a_state_that_cannot_be_used_stops_the_server_and_stays() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    home.call(&["project", "new", "--local", "site"]);
    server.kill();
    let good = fs::read_to_string(home.state_file()).unwrap();
    let cases = [
        (good[..good.len() / 2].to_owned(), "broken"),
        (String::new(), "broken"),
        (good.replace("\"version\":3", "\"version\":4"), "version 4"),
        (good.replace("\"site\"", "\"shop\""), "rule"),
        (good.replace("\"id\":2", "\"id\":1"), "rule"),
        (good.replace("\"next_id\":3", "\"next_id\":2"), "rule"),
        (
            good.replace("\"next_id\":3", &format!("\"next_id\":{}", u64::MAX)),
            "no new IDs",
        ),
        (
            good.replace("\"revision\":2", &format!("\"revision\":{}", u64::MAX)),
            "revision",
        ),
        (
            good.replacen("\"folders\":[]", r#""folders":["/a","/a"]"#, 1),
            "folder twice",
        ),
        (
            good.replacen("\"tabs\":[]", &format!("\"tabs\":[{}]", wide_tab(257)), 1),
            "256 panes",
        ),
        (
            good.replacen("\"folders\":[]", &many_folders(3 << 20), 1),
            "2 MiB",
        ),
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
    // The one before is fine.
    let before = good.replace("\"version\":3", "\"version\":2");
    fs::write(home.state_file(), before).unwrap();
    assert_eq!(home.serve().client().state().projects.len(), 2);
}

/// A state from before tabs had a focus.
#[test]
fn a_state_without_a_focus_keeps_its_panes() {
    fn forget(value: &mut serde_json::Value) -> usize {
        match value {
            serde_json::Value::Object(map) => {
                usize::from(map.remove("focus").is_some())
                    + map.values_mut().map(forget).sum::<usize>()
            }
            serde_json::Value::Array(all) => all.iter_mut().map(forget).sum(),
            _ => 0,
        }
    }
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    home.call(&["tab", "new", "shop"]);
    server.kill();
    let mut state = serde_json::from_slice(&fs::read(home.state_file()).unwrap()).unwrap();
    assert_eq!(forget(&mut state), 1);
    fs::write(home.state_file(), state.to_string()).unwrap();
    let tabs = &home.serve().client().state().projects[0].tabs;
    assert_eq!((tabs.len(), tabs[0].focus), (1, None));
}

#[test]
fn a_disk_that_takes_nothing_is_told_and_tried_again() {
    let home = Home::new();
    let server = home.serve();
    // In the way of the new file.
    let block = home.folder().join("state.json.new");
    fs::create_dir(&block).unwrap();
    let out = home.kea(&["project", "new", "--local", "shop"]);
    assert!(out.status.success(), "it is done, only not saved");
    assert!(out.stdout.ends_with(b"\nproject: 1\n"));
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
            .call("project.new", json!({"local": true, "name": "b"}))
            .unwrap()
            .saved
    );
}

#[test]
fn a_server_with_a_state_starts_also_when_the_disk_takes_nothing() {
    let home = Home::new();
    let block = home.folder().join("state.json.new");
    fs::create_dir_all(&block).unwrap();
    fs::set_permissions(home.folder(), fs::Permissions::from_mode(0o700)).unwrap();
    let file = home.state_file().display().to_string();
    // Without one, it must write the ID of this machine first.
    let error = home.serve_fails();
    assert!(
        error.contains(&file) && error.contains("disk has room"),
        "{error}"
    );
    fs::remove_dir(&block).unwrap();
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    server.kill();

    fs::create_dir(&block).unwrap();
    let server = home.serve();
    let mut client = server.client();
    assert_eq!(client.state().projects.len(), 1);
    let renamed = client.call("project.rename", json!({"project": 1, "name": "site"}));
    assert!(!renamed.unwrap().saved);
    server.kill();

    // The socket is a new file for each server, so this one cannot start. It says where and why.
    fs::set_permissions(home.folder(), fs::Permissions::from_mode(0o500)).unwrap();
    let error = home.serve_fails();
    fs::set_permissions(home.folder(), fs::Permissions::from_mode(0o700)).unwrap();
    let socket = home.socket().display().to_string();
    assert!(
        error.contains(&socket) && error.contains("you may write"),
        "{error}"
    );
}

/// The error output of a server that nobody reads any more is full at some time.
#[test]
fn a_full_error_output_does_not_stop_the_saving() {
    let home = Home::new();
    let (_nobody_reads, mut full) = UnixStream::pair().unwrap();
    full.set_nonblocking(true).unwrap();
    while full.write(&[b'x'; 1024]).is_ok() {}
    while full.write(b"x").is_ok() {}
    full.set_nonblocking(false).unwrap();
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    kea.arg("serve").stderr(OwnedFd::from(full));
    let server = Server::start(kea, home.socket());
    let mut client = server.client();
    let block = home.folder().join("state.json.new");
    fs::create_dir(&block).unwrap();
    // More than one, because the first complaint can still find a place somewhere.
    for name in ["a", "b", "c", "d"] {
        let called = client.call("project.new", json!({"local": true, "name": name}));
        assert!(!called.unwrap().saved);
    }
    fs::remove_dir(&block).unwrap();
    let called = client.call("project.new", json!({"local": true, "name": "e"}));
    assert!(called.unwrap().saved);
}

/// A disk can hang, such as a network folder. Then a change waits, and reading does not.
#[test]
fn a_command_that_changes_nothing_does_not_wait_for_the_disk() {
    let home = Home::new();
    let server = home.serve();
    let _full = home.stop_disk();
    let mut waits = server.client();
    let command = "project.new".to_owned();
    let args = json!({"local": true, "name": "shop"})
        .as_object()
        .unwrap()
        .clone();
    let ask = Ask::CallCommand { command, args };
    waits.send(&ask.encode(&RequestId::Number(1)).unwrap());
    let mut reader = server.client();
    eventually("the change is there", || {
        let list = reader.call("project.list", json!({})).unwrap();
        list.saved && list.result["projects"][0]["name"] == "shop"
    });
    // The change itself has no answer yet.
    waits.stream.set_nonblocking(true).unwrap();
    let read = waits.stream.read(&mut [0]);
    assert!(read.is_err_and(|e| e.kind() == ErrorKind::WouldBlock));
}

// ---- Events ----

#[test]
fn a_client_that_was_away_gets_what_changed() {
    let home = Home::new();
    let server = home.serve();
    let mut agent = server.client();
    for name in ["a", "b", "c"] {
        agent
            .call("project.new", json!({"local": true, "name": name}))
            .unwrap();
    }
    let mut copy = StateCopy::default();
    let mut away = server.client();
    let first = away.subscribe(None);
    let seen = first.position.clone();
    copy.apply(first).unwrap();
    assert_eq!(copy.projects(), agent.state().projects);
    drop(away);

    agent
        .call(
            "project.remove",
            json!({"delete_all_data": true, "project": "a"}),
        )
        .unwrap();
    agent.call("tab.new", json!({"project": "c"})).unwrap();
    agent
        .call("project.new", json!({"local": true, "name": "d"}))
        .unwrap();
    let mut back = server.client();
    let changed = back.subscribe(Some(seen.clone()));
    let names: Vec<_> = changed.changed.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["c", "d"], "only what is new");
    let now = changed.position.clone();
    copy.apply(changed).unwrap();
    assert_eq!(copy.projects(), agent.state().projects);

    // From here on, each change comes by itself.
    agent
        .call("project.rename", json!({"project": "b", "name": "e"}))
        .unwrap();
    copy.apply(back.changed()).unwrap();
    assert_eq!(copy.projects(), agent.state().projects);
    // One that missed nothing hears so at once.
    let state = agent.state();
    let nothing = server.client().subscribe(Some(state.position.clone()));
    assert!(nothing.changed.is_empty() && nothing.projects.len() == 3);
    assert_eq!(nothing.position, state.position);

    // A revision that did not come yet says nothing either.
    let Position { run, revision } = state.position.clone();
    let revision = revision + 1;
    let future = server.client().subscribe(Some(Position { run, revision }));
    assert_eq!(future.changed.len(), 3);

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
        .call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
    agent
        .call("folder.add", json!({"project": "shop", "folder": folder}))
        .unwrap();
    let mut slow = server.client();
    let mut copy = StateCopy::default();
    copy.apply(slow.subscribe(None)).unwrap();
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
        copy.apply(changed).unwrap();
        events += 1;
    }
    assert_eq!(copy.projects(), end.projects);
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

    // One that goes in the middle of a frame.
    server.client().send(&[0, 0, 1, 0, 2, b'{']);
    good.call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
}

#[test]
fn a_client_that_says_nothing_has_5_seconds() {
    let home = Home::new();
    let server = home.serve();
    let start = Instant::now();
    let mut silent = server.connect();
    // Nobody waits for it.
    let mut good = server.client();
    good.call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
    assert!(silent.next().is_none());
    // Only a lower limit: the server counts from later on, and a machine can be slow.
    assert!(start.elapsed() >= Duration::from_secs(5));
    good.state();
}

/// With few open files, clients could else use up the ones that saving needs.
#[test]
fn too_many_clients_are_told_and_do_not_stop_the_saving() {
    let home = Home::new();
    let mut shell = home.command("sh");
    let script = r#"ulimit -n 104; exec "$0" serve"#;
    shell.args(["-c", script, &home.own_kea()]);
    let server = Server::start(shell, home.socket());
    let mut first = server.client();
    let mut others: Vec<_> = (1..32).map(|_| server.client()).collect();
    let mut one_more = server.connect();
    match one_more.next() {
        Some(FromServer::Refused(refused)) => {
            assert_eq!((refused.id, refused.reason), (None, Reason::NoRoom));
        }
        other => panic!("{other:?}"),
    }
    assert!(one_more.next().is_none());
    let (code, reason, why) = home.fails(&["project", "list"]);
    assert_eq!((code, reason.as_str()), (1, "no_room"), "{why}");
    let called = first.call("project.new", json!({"local": true, "name": "shop"}));
    assert!(called.unwrap().saved);
    // One that goes makes a place.
    others.pop();
    eventually("there is a place again", || {
        home.kea(&["project", "list"]).status.success()
    });
}

#[test]
fn a_client_with_a_new_role_gets_a_hello() {
    let home = Home::new();
    let server = home.serve();
    let mut agent = server.connect();
    let hello = br#"{"versions":{"version":9,"oldest":9},"role":"agent","build":"9"}"#;
    agent.frame(1, hello);
    assert!(matches!(agent.next(), Some(FromServer::Hello(_))));
    assert_eq!(agent.ask(&Ask::GetState {}), Err(Reason::Version));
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
