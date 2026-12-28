//! The names of panes: who can have which, and that a command takes one where it takes a number.

use std::process::Output;

use kea_client::{PaneName, Reason};
use serde_json::{Value, json};

use crate::client::Home;
use crate::editor::{Editors, neovims};
use crate::screens::{home, shows};
use crate::streams::{block_on, open};
use crate::workers::tab;

/// Such as `3: server`, for each pane with a name.
fn names(home: &Home) -> Vec<String> {
    fn add(found: &mut Vec<String>, layout: &Value) {
        if let Some(pane) = layout.get("pane") {
            let name = pane["name"].as_str();
            found.extend(name.map(|name| format!("{}: {name}", pane["id"])));
        }
        for part in layout["split"]["parts"].as_array().into_iter().flatten() {
            add(found, &part["layout"]);
        }
    }
    let mut found = Vec::new();
    for project in home.call(&["project", "list"])["projects"]
        .as_array()
        .unwrap()
    {
        for tab in project["tabs"].as_array().unwrap() {
            add(&mut found, &tab["layout"]);
        }
        for hidden in project["hidden"].as_array().unwrap() {
            add(&mut found, &json!({ "pane": hidden }));
        }
    }
    found
}

#[test]
fn a_name_is_of_one_pane_of_the_project_and_stays_until_the_pane_ends() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    home.call(&[
        "tab",
        "new",
        "shop",
        "--name",
        "work",
        "--pane-name",
        "server",
    ]);
    home.call(&["pane", "split", "server", "--name", "Tests"]);
    assert_eq!(names(&home), ["3: server", "4: Tests"]);
    let long = "ä".repeat(40);
    for wrong in ["12", " a", "a ", "a\tb", &format!("{long}ä"), "a@3fa9c1d2"] {
        let (code, reason, why) = home.fails(&["pane", "rename", "4", wrong]);
        assert_eq!((code, &reason[..]), (1, "invalid_params"), "{wrong}: {why}");
    }
    let taken = ["pane", "rename", "4", "SERVER"];
    let (_, reason, why) = home.fails(&taken);
    assert_eq!(reason, "name_taken");
    assert_eq!(why, "another pane of this project has this name");
    // Nothing opens when its name is taken.
    let args = ["split", "4", "--app", "empty", "--name", "tests"];
    assert_eq!(home.fails(&args).1, "name_taken");
    assert_eq!(names(&home), ["3: server", "4: Tests"]);
    // Its own one in other letters is no other name.
    home.call(&["pane", "rename", "tests", "tests"]);
    home.call(&["pane", "rename", "server", &long]);
    home.call(&["pane", "rename", &long, "server 2"]);
    drop(server);
    let _server = home.serve();
    assert_eq!(names(&home), ["3: server 2", "4: tests"]);
    home.call(&["pane", "rename", "server 2", ""]);
    home.call(&["pane", "rename", "3", "tests 2"]);
    home.call(&["pane", "end", "tests"]);
    // The name is free again.
    home.call(&["pane", "rename", "3", "tests"]);
    assert_eq!(names(&home), ["3: tests"]);
}

#[test]
fn a_name_means_the_own_project_first_and_else_the_only_one() {
    let (home, server) = home();
    let first = tab(&home, "cat");
    home.run(&["pane", "rename", &first.to_string(), "server"]);
    home.call(&["project", "new", "--local", "site"]);
    let second = home.call(&["tab", "new", "site", "--pane-name", "Server"])["pane"].clone();
    home.call(&["tab", "new", "site", "--pane-name", "logs"]);
    let state = server.client().state();
    let worker = state.projects[0].worker.clone().unwrap();
    let inside = |args: &[&str]| -> Output {
        let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
        let own = format!("{first}@{}", worker.as_str());
        kea.env("KEA_PANE", own).args(args).output().unwrap()
    };
    let (_, reason, why) = home.fails(&["capture", "server"]);
    assert_eq!(reason, "invalid_params");
    assert_eq!(
        why,
        format!(
            "more than one pane has the name 'server': pane {first} of 'shop', pane {second} of \
             'site'. Say its number"
        )
    );
    // `send` would say that the other one has no terminal.
    let out = inside(&["pane", "send", "server", "hello", "--enter"]);
    assert!(out.status.success(), "{out:?}");
    shows(&home, first, "hello");
    // One of another project, and one that is nowhere.
    assert!(inside(&["pane", "focus", "logs"]).status.success());
    // Never the own pane in place of it.
    for args in [
        &["pane", "end", "nobody"][..],
        &["pane", "close", "nobody"],
        &["pane", "close", "nobody", "save"],
        &["pane", "send", "nobody", "x", "--enter"],
        &["pane", "press", "nobody", "enter"],
        &["pane", "hide", "nobody"],
        &["split", "nobody"],
    ] {
        let error = String::from_utf8(inside(args).stderr).unwrap();
        assert_eq!(error, "kea: no pane has the name 'nobody'\n", "{args:?}");
    }
    // A word that is something else for the command is no name, and the own pane is meant.
    assert!(
        inside(&["split", "down", "--app", "empty"])
            .status
            .success()
    );
    assert!(
        inside(&["pane", "press", "b", "y", "e", "enter"])
            .status
            .success()
    );
    shows(&home, first, "bye");
    block_on(async {
        let connection = open(&home).await;
        let name = |name: &str| PaneName::Text(name.to_owned());
        let own = name(&format!("server@{}", worker.as_str()));
        assert!(connection.attach(own, None, None).await.is_ok());
        let nobody = connection.attach(name("nobody"), None, None).await;
        let Err(kea_client::Error::Refused(refused)) = nobody else {
            panic!("a pane that is not there is shown");
        };
        assert_eq!(refused.reason, Reason::NoSuchPane);
    });
}

#[test]
fn a_name_stays_when_the_program_ends() {
    let (home, _server) = home();
    let pane = tab(&home, "read -r line; exit 7");
    home.run(&["pane", "rename", &pane.to_string(), "server"]);
    home.run(&["pane", "send", "server", "", "--enter"]);
    assert_eq!(home.kea(&["wait", "server"]).status.code(), Some(7));
    assert_eq!(names(&home), [format!("{pane}: server")]);
}

/// `kea pane close save` in a pane closes that pane, and saves. So no other pane can have this name.
#[test]
fn a_word_that_a_command_knows_is_no_name() {
    let home = Home::new();
    let _server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    home.call(&["tab", "new", "shop"]);
    for word in [
        "save", "Drop", "down", "enter", "Up", "ctrl+c", "y", "--json",
    ] {
        let args = ["pane.rename", "--pane=3", &format!("--name={word}")];
        let (code, reason, why) = home.fails(&args);
        assert_eq!((code, &reason[..]), (1, "invalid_params"), "{word}: {why}");
    }
    let why = home.fails(&["pane", "rename", "3", "save"]).2;
    assert!(why.contains("'save' is a word of 'pane close'"), "{why}");
    for new in [
        &["split", "3", "--app", "empty", "--name", "save"][..],
        &[
            "tab",
            "new",
            "shop",
            "--app",
            "empty",
            "--pane-name",
            "save",
        ],
    ] {
        assert_eq!(home.fails(new).2, why);
    }
    assert_eq!(names(&home), [""; 0]);
    home.call(&["pane", "rename", "3", "saved"]);
}

#[test]
fn a_new_editor_can_not_have_the_word_of_a_command_as_its_name() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let edit = ["edit", &editors.first, "shop/a.txt", "--name", "save"];
        let why = editors.home.fails(&edit).2;
        assert!(why.contains("'save' is a word of 'pane close'"), "{why}");
        assert_eq!(names(&editors.home), [""; 0]);
    }
}

/// An accent can be a part of its letter, or a character of its own after it. Nobody sees which.
#[test]
fn a_letter_is_the_same_in_both_ways_to_write_it() {
    let (one, two) = ("caf\u{e9}", "cafe\u{301}");
    let home = Home::new();
    let _server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    home.call(&["tab", "new", "shop", "--pane-name", one]);
    home.call(&["split", "3", "--app", "empty"]);
    assert_eq!(home.fails(&["pane", "rename", "4", two]).1, "name_taken");
    home.call(&["pane", "end", two]);
    assert_eq!(names(&home), [""; 0]);
}
