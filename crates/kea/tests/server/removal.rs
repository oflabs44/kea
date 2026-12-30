//! Removing a project for good: all that Kea keeps for it goes, and no folder with code does.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;

use crate::client::{Home, Server, eventually};
use crate::editor::{Editors, neovims};
use crate::screens;
use crate::tasks::agent;

const ALL: [&str; 6] = [
    "project",
    "remove",
    "shop",
    "--open",
    "end",
    "--delete-all-data",
];

/// The project "shop" with a folder of code beside its notes: the one of [`screens::home`] has the notes in it.
fn home() -> (Home, Server) {
    let (home, server) = screens::home();
    let code = home.path.join("shop");
    fs::create_dir(&code).unwrap();
    home.run(&["folder", "remove", "shop", &home.mark()]);
    home.run(&["folder", "add", "shop", code.to_str().unwrap()]);
    (home, server)
}

fn names(home: &Home) -> Vec<String> {
    let state = home.client().state();
    let all = state.projects.iter();
    all.map(|one| one.name.clone()).collect()
}

fn notes(home: &Home, project: &str) -> PathBuf {
    let made = home.run(&["project", "notes", project])["notes_folder"].take();
    PathBuf::from(made.as_str().unwrap())
}

fn git(folder: &Path, words: &[&str]) {
    let out = Command::new("git").args(words).current_dir(folder).output();
    let out = out.unwrap();
    assert!(out.status.success(), "{words:?}: {out:?}");
}

fn notices(home: &Home, args: &[&str]) -> String {
    let out = home.kea(args);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn without_the_flag_nothing_changes_and_the_person_hears_what_would_go() {
    let (home, _server) = home();
    let pane = agent(&home);
    let folder = notes(&home, "shop");
    home.run(&["task", "new", "Prices", "--project", "shop"]);
    // As an older window and a script from before say it.
    for more in [&[][..], &["--open", "end"]] {
        let (_, reason, why) = home.fails(&[&["project", "remove", "shop"], more].concat());
        assert_eq!(reason, "invalid_params");
        for part in [
            "nothing changed",
            "1 task with all that was said",
            folder.to_str().unwrap(),
            "the folders that were added to it",
            "--delete-all-data",
            "kea project archive \"shop\"",
        ] {
            assert!(why.contains(part), "{part}: {why}");
        }
    }
    let asked = home.run(&["project", "remove", "shop", "--open", "ask"]);
    assert_eq!(asked["panes"], json!([pane]));
    assert_eq!(asked["goes"].as_array().unwrap().len(), 2, "{asked}");
    assert_eq!(asked["stays"], json!([]));
    assert_eq!(names(&home), ["shop"]);
    assert!(folder.join("README.md").exists());
}

/// Each project has a small folder that is more than its notes. Whatever it is, it stays whole.
#[test]
fn no_folder_with_code_goes() {
    let (home, _server) = home();
    let code = home.path.join("code");
    fs::create_dir_all(code.join("src")).unwrap();
    fs::write(code.join("src/main.rs"), "mine").unwrap();
    git(&code, &["init", "-q"]);
    home.run(&["project", "new", "--local", "work"]);
    home.run(&["folder", "add", "work", code.to_str().unwrap()]);
    let new = |name: &str| {
        home.run(&["project", "new", "--local", name]);
        notes(&home, name)
    };
    // It is an own repository without and with an origin, has a clone in it, a folder of another project in it, and it is a link to code.
    let own = new("own");
    fs::write(own.join("main.rs"), "mine").unwrap();
    git(&own, &["init", "-q"]);
    let origin = new("origin");
    git(&origin, &["init", "-q"]);
    git(
        &origin,
        &["remote", "add", "origin", "git@example.com:me/x.git"],
    );
    let clone = new("clone");
    fs::create_dir(clone.join("lib")).unwrap();
    git(&clone.join("lib"), &["init", "-q"]);
    let holds = new("holds");
    fs::create_dir(holds.join("app")).unwrap();
    fs::write(holds.join("app/main.rs"), "mine").unwrap();
    home.run(&["folder", "add", "work", holds.join("app").to_str().unwrap()]);
    let link = new("link");
    let real = home.path.join("real");
    fs::rename(&link, &real).unwrap();
    fs::remove_dir_all(&real).unwrap();
    symlink(&code, &link).unwrap();
    // This one is only notes, with a link out of it.
    let plain = new("plain");
    symlink(&code, plain.join("code")).unwrap();

    for (name, folder) in [
        ("own", &own),
        ("origin", &origin),
        ("clone", &clone),
        ("holds", &holds),
        ("link", &link),
    ] {
        let asked = home.run(&["project", "remove", name, "--open", "ask"]);
        let stays = asked["stays"][0].as_str().unwrap();
        assert!(stays.starts_with(folder.to_str().unwrap()), "{stays}");
        assert!(asked["others"].is_null(), "{asked}");
        let says = notices(&home, &["project", "remove", name, "--delete-all-data"]);
        assert!(says.contains(&format!("this stays: {stays}")), "{says}");
        assert!(folder.symlink_metadata().is_ok());
    }
    assert!(origin.join("README.md").exists() && clone.join("lib/.git").exists());
    assert!(has_mine(&holds.join("app/main.rs")));
    assert!(has_mine(&own.join("main.rs")) && own.join(".git/HEAD").exists());
    home.run(&["project", "remove", "plain", "--delete-all-data"]);
    assert!(!plain.exists());
    // Its folders are only named in it.
    home.run(&["project", "remove", "work", "--delete-all-data"]);
    assert!(has_mine(&code.join("src/main.rs")) && code.join(".git").exists());
    assert_eq!(names(&home), ["shop"]);
}

fn has_mine(file: &Path) -> bool {
    fs::read_to_string(file).is_ok_and(|text| text == "mine")
}

#[test]
fn what_cannot_go_is_named_and_the_same_command_goes_on() {
    let (home, server) = home();
    let folder = notes(&home, "shop");
    let locked = folder.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("a.md"), "x").unwrap();
    let may_write = |yes: bool| {
        let mode = fs::Permissions::from_mode(if yes { 0o755 } else { 0o555 });
        fs::set_permissions(&locked, mode).unwrap();
    };
    may_write(false);
    home.run(&["task", "new", "Prices", "--project", "shop"]);
    let (_, _, why) = home.fails(&ALL);
    assert!(why.contains(folder.to_str().unwrap()), "{why}");
    assert!(why.contains("The same command tries it again"), "{why}");
    // It is no project any more, but one can see that something is left, also after a new start.
    server.kill();
    let _server = home.serve();
    let shown = home.run(&["project", "show", "shop"])["project"].take();
    assert_eq!(shown["stage"], "removed");
    assert_eq!(home.run(&["task", "list"]), json!({"tasks": []}));
    for refused in [
        &["tab", "new", "shop"][..],
        &["project", "unarchive", "shop"],
        &["project", "archive", "shop"],
        &["project", "notes", "shop"],
    ] {
        let why = home.fails(refused).2;
        assert!(why.contains("is being removed"), "{refused:?}: {why}");
    }
    may_write(true);
    home.run(&["project", "remove", "shop", "--delete-all-data"]);
    assert!(!folder.exists());
    assert_eq!(names(&home), [] as [&str; 0]);
}

#[test]
fn an_agent_removes_its_own_project_from_its_own_pane() {
    let (home, _server) = home();
    let lead = agent(&home);
    let folder = notes(&home, "shop");
    let own = "\"$KEA_BIN\" project remove shop --open end --delete-all-data";
    home.run(&["pane", "send", &lead.to_string(), own, "--enter"]);
    eventually("all of it is gone", || {
        names(&home).is_empty() && !folder.exists()
    });
}

#[test]
fn an_archived_project_goes_without_coming_back_first() {
    let (home, _server) = home();
    let folder = notes(&home, "shop");
    home.run(&["task", "new", "Prices", "--project", "shop"]);
    home.run(&["project", "archive", "shop"]);
    let why = home.fails(&["project", "remove", "shop"]).2;
    assert!(why.contains("1 task"), "{why}");
    home.run(&ALL);
    assert!(!folder.exists());
    assert_eq!(names(&home), [] as [&str; 0]);
}

/// Another computer removed the project. Its text is safe here, and all goes when somebody saved it.
#[test]
fn text_that_is_not_saved_keeps_a_removed_project_here() {
    for folder in neovims() {
        let mut editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        editors.press(&pane, &["i", "h", "i", "escape"]);
        eventually("the text is not saved", || {
            let ask = ["project", "remove", "shop", "--open", "ask"];
            editors.home.call(&ask)["buffers"].is_array()
        });
        editors.kill_server();
        (editors.home).change_state(|state| state["projects"][0]["stage"] = json!("removing"));
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        let home = &editors.home;
        eventually("the person hears it", || {
            let told = home.run(&["notify", "list"])["notifications"].to_string();
            told.contains("shop is removed, but not here yet") && told.contains("a.txt")
        });
        assert_eq!(names(home), ["shop"]);
        editors.type_text(&pane, ":w");
        editors.press(&pane, &["enter"]);
        eventually("it is gone", || names(home).is_empty());
        let file = fs::read_to_string(home.path.join("shop/a.txt")).unwrap();
        assert!(file.starts_with("hiline 1\n"), "{file}");
    }
}
