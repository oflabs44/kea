//! The search behind the picker: by a command, as an agent uses it, and as a window does.

use std::ffi::OsStr;
use std::fs::{self, File, Permissions};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kea_protocol::client::{Ask, Event, FromServer, PickSource, PickState, Picked, Query, Tell};
use kea_protocol::rpc::Reason;
use kea_protocol::state::ProjectId;
use serde_json::{Value, json};

use crate::client::{Client, Home};
use crate::editor::{Editors, SETUP, setup_folder};
use crate::eventually;
use crate::turns::on_each;

pub fn write(folder: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let file = folder.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
}

/// A home with the project 1, `shop`, and its files.
pub fn shop(files: &[(&str, &str)]) -> (Home, PathBuf) {
    let home = Home::new();
    let folder = home.path.join("shop");
    fs::create_dir(&folder).unwrap();
    write(&folder, files);
    (home, folder)
}

pub fn pick(home: &Home, args: &[&str]) -> Value {
    let out = home.kea(&[&["pick"], args, &["--json"]].concat());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {error}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn texts(picked: &Value) -> Vec<&str> {
    let rows = picked["rows"].as_array().unwrap().iter();
    rows.map(|row| row["text"].as_str().unwrap()).collect()
}

/// The marked letters of the first row.
fn marked(picked: &Value) -> String {
    let row = &picked["rows"][0];
    let text: Vec<char> = row["text"].as_str().unwrap().chars().collect();
    let marks = row["marks"].as_array().unwrap().iter();
    let part = |mark: &Value| {
        let at = |end: usize| mark[end].as_u64().unwrap() as usize;
        text[at(0)..at(1)].iter().collect::<String>()
    };
    marks.map(part).collect::<Vec<_>>().join("|")
}

// ---- Files ----

/// The queries of the trial, with the names that came too high there with other settings or libraries.
#[test]
fn the_name_that_a_person_means_comes_first() {
    let names = [
        "README.ar.md",
        "README.md",
        "packages/app/e2e/utils/terminal.ts",
        "packages/app/src/session/list.test.ts",
        "packages/app/src/session/list.ts",
        "packages/cli-rs/crates/cli/tests/fixtures/cli/help/session.list.txt",
        "packages/cli/dev/tui.ts",
        "packages/cli/src/commands/handlers/session/list.ts",
        "packages/client/src/pty-handoff.ts",
        "packages/desktop/src/main/service/sidecar-credentials.test.ts",
        "packages/desktop/src/main/service/sidecar-probe.ts",
        "packages/gui-plugins/src/terminal/label.tsx",
        "packages/gui-plugins/src/wsl/sidecar.ts",
        "packages/server/src/handlers/persistent-pty-handoff.ts",
        "packages/session-ui/component-tests/read-image.spec.ts",
        "packages/session-ui/src/timeline-next/a.ts",
        "packages/session-ui/src/timeline-next/timeline-next.css",
        "packages/tui/AGENTS.md",
        "packages/tui/package.json",
        "services/site/public/media/heroes/terminal-landscape.jpg",
    ];
    let (home, _) = shop(&names.map(|name| (name, "")));
    let _server = home.serve();
    for (query, first, letters) in [
        ("readme", "README.md", "README"),
        ("package tui", "packages/tui/AGENTS.md", "package|tui"),
        (
            "sidecar",
            "packages/gui-plugins/src/wsl/sidecar.ts",
            "sidecar",
        ),
        ("sess list", "packages/app/src/session/list.ts", "sess|list"),
        (
            "terminla",
            "packages/gui-plugins/src/terminal/label.tsx",
            "termin|la",
        ),
        (
            "pty_handoff",
            "packages/client/src/pty-handoff.ts",
            "pty|handoff",
        ),
        // A file with that name, and not the shorter one in a folder with it.
        (
            "timline next",
            "packages/session-ui/src/timeline-next/timeline-next.css",
            "tim|line|next",
        ),
    ] {
        let picked = pick(&home, &["files", query, "--folder", "shop"]);
        assert_eq!(texts(&picked)[0], first, "{query}");
        assert_eq!(marked(&picked), letters, "{query}");
    }
}

#[test]
fn hidden_and_ignored_files_stay_out_until_somebody_asks() {
    let (home, folder) = shop(&[
        (".gitignore", "/build\n*.log\n"),
        (".env", "key"),
        ("build/out.js", "key"),
        ("src/main.rs", "key"),
        ("src/a.log", "key"),
        // As in a worktree, where it is a file.
        (".git/config", "key"),
        ("lib/.git", "key"),
    ]);
    // A circle, and a file outside.
    symlink("..", folder.join("src/up")).unwrap();
    fs::write(home.path.join("outside"), "key").unwrap();
    symlink("../outside", folder.join("link")).unwrap();
    let closed = folder.join("closed");
    write(&closed, &[("in", "key")]);
    fs::set_permissions(&closed, Permissions::from_mode(0o000)).unwrap();
    write(&folder, &[("shut", "key")]);
    fs::set_permissions(folder.join("shut"), Permissions::from_mode(0o000)).unwrap();
    let _server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    let some = pick(&home, &["files", "", "--project", "shop"]);
    assert_eq!(texts(&some), ["shut", "src/main.rs"]);
    assert_eq!((&some["total"], &some["cut"]), (&json!(2), &json!(false)));
    let all = pick(&home, &["files", "", "--project", "shop", "--all"]);
    let every = [
        ".env",
        "shut",
        "src/a.log",
        ".gitignore",
        "src/main.rs",
        "build/out.js",
    ];
    assert_eq!(texts(&all), every);
    let lines = pick(&home, &["text", "key", "--project", "shop"]);
    assert_eq!(lines["rows"][0]["detail"], "src/main.rs");
    assert_eq!(lines["total"], 1);
    fs::set_permissions(&closed, Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_strange_name_is_safe_to_show_and_can_be_opened() {
    let (home, folder) = shop(&[("two\nlines \u{1b}[2J", "word"), ("turn\u{202e}ed", "word")]);
    // macOS has only names in UTF-8.
    let strange = folder.join(OsStr::from_bytes(b"caf\xe9"));
    let has_bytes = fs::write(&strange, "word").is_ok();
    let _server = home.serve();
    let picked = pick(&home, &["files", "", "--folder", "shop"]);
    let mut names = vec!["turn\u{fffd}ed", "two\u{fffd}lines \u{fffd}[2J"];
    if has_bytes {
        names.insert(0, "caf\u{fffd}");
        let file = strange.as_os_str().as_bytes();
        assert_eq!(picked["rows"][0]["file"], json!(file));
    }
    assert_eq!(texts(&picked), names);
    let last = folder.join("two\nlines \u{1b}[2J");
    assert_eq!(picked["rows"][names.len() - 1]["file"], json!(last));
    for args in [["files", ""], ["text", "word"]] {
        let out = home.kea(&[&["pick"], &args[..], &["--folder", "shop"]].concat());
        let out = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.lines().count(), names.len(), "{out}");
        let is_safe = |c: char| c == '\n' || !(c.is_control() || c == '\u{202e}');
        assert!(out.chars().all(is_safe), "{out:?}");
    }
}

#[test]
fn a_project_with_several_folders_has_each_file_once() {
    let (home, folder) = shop(&[("a.rs", "x"), ("lib/b.rs", "x")]);
    write(&home.path.join("site"), &[("c.rs", "x")]);
    symlink("shop", home.path.join("same")).unwrap();
    let _server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    // One in another, one that is not there, and a second name for the first.
    for more in ["shop/lib", "site", "gone", "same"] {
        home.call(&["folder", "add", "shop", more]);
    }
    let out = home.kea(&["pick", "files", "", "--project", "shop", "--json"]);
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(
        said.contains("not searched") && said.contains("gone"),
        "{said}"
    );
    let picked: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(texts(&picked), ["lib/b.rs", "shop/a.rs", "site/c.rs"]);
    assert_eq!(picked["rows"][0]["file"], json!(folder.join("lib/b.rs")));
}

#[test]
fn a_command_says_what_it_cannot_do() {
    let (home, folder) = shop(&[("a", "x")]);
    let _server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    home.call(&["project", "new", "--local", "talk"]);
    fs::rename(&folder, home.path.join("moved")).unwrap();
    let long = "x".repeat(257);
    for (args, reason) in [
        (&["files", "a", "--project", "shop"][..], "folder"),
        (&["files", "a", "--project", "talk"], "folder"),
        (&["files", "a", "--project", "nope"], "no_such_project"),
        // Not in a pane of Kea.
        (&["files", "a"], "invalid_params"),
        (&["text", " ", "--folder", "."], "invalid_params"),
        (&["text", "a\nb", "--folder", "."], "invalid_params"),
        (&["text", &long, "--folder", "."], "invalid_params"),
        (
            &["files", "a", "--folder", ".", "--limit", "0"],
            "invalid_params",
        ),
        (
            &["files", "a", "--folder", ".", "--project", "shop"],
            "invalid_params",
        ),
    ] {
        let (_, said, why) = home.fails(&[&["pick"], args].concat());
        assert_eq!(said, reason, "{args:?}: {why}");
    }
}

/// Without a folder or a project, it is the project of the pane that the command runs in.
#[test]
fn in_a_pane_the_project_is_known_and_its_open_files_come_first() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let shop = editors.home.path.join("shop");
        write(&shop, &[("a", ""), ("deep/er/c.txt", "")]);
        let first = editors.edit("shop/deep/er/c.txt", &[]);
        let picked = pick(&editors.home, &["files", "", "--pane", &first]);
        assert_eq!(texts(&picked), ["deep/er/c.txt", "a", "a.txt", "b.txt"]);
        let mut kea = editors.home.command(env!("CARGO_BIN_EXE_kea"));
        let state = editors.server.as_ref().unwrap().client().state();
        let worker = state.projects[0].worker.as_ref().unwrap();
        kea.env("KEA_PANE", format!("{first}@{}", worker.as_str()));
        let out = kea.args(["pick", "files", "txt"]).output().unwrap();
        let out = String::from_utf8(out.stdout).unwrap();
        let shop = shop.display();
        assert_eq!(
            out,
            format!("{shop}/deep/er/c.txt\n{shop}/a.txt\n{shop}/b.txt\n")
        );
    });
}

/// What a person picks shows where they work, and nothing is lost for it.
#[test]
fn a_picked_file_takes_the_editor_or_the_empty_pane_of_the_tab() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let home = &editors.home;
        let show = |pane: &str| home.call(&["editor", "show", pane])["editor"].clone();
        let shell = home.call(&["split", &editors.first, "--", "sleep", "100"]);
        let shell = shell["pane"].to_string();
        let pick = |file: &str, more: &[&str]| {
            let args = [&["edit", &shell, file, "--reuse"], more].concat();
            home.call(&args)["pane"].to_string()
        };
        // No editor is there yet.
        let pane = pick("shop/a.txt", &["--line", "2", "--column", "3"]);
        assert_eq!(
            show(&pane)["cursor"],
            json!({"line": 2, "column": 3, "byte": 3})
        );
        assert!(![&editors.first, &shell].contains(&&pane));
        editors.press(&pane, &["i", "n", "e", "w"]);
        fs::write(home.path.join("shop/b.txt"), "one\n\tzwölf two\n").unwrap();
        let place = ["--line", "2", "--column", "8"];
        assert_eq!(pick("shop/b.txt", &place), pane);
        let shown = show(&pane);
        assert_eq!(shown["mode"], "normal");
        assert!(shown["file"].as_str().unwrap().ends_with("shop/b.txt"));
        assert_eq!(shown["cursor"], json!({"line": 2, "column": 8, "byte": 9}));
        // As after any jump, Ctrl+O leads back. The text that is not saved is still there.
        editors.press(&pane, &["ctrl+o"]);
        eventually("the first file is back", || {
            let shown = show(&pane);
            shown["file"].as_str().unwrap().ends_with("shop/a.txt") && shown["unsaved"] == true
        });

        // The same text by a link to it, also when a key of before waits for one more.
        std::os::unix::fs::symlink("a.txt", home.path.join("shop/link.txt")).unwrap();
        editors.press(&pane, &["i", "ctrl+r"]);
        assert_eq!(pick("shop/link.txt", &["--line", "1"]), pane);
        let shown = show(&pane);
        assert_eq!(
            (&shown["mode"], &shown["unsaved"]),
            (&json!("normal"), &json!(true))
        );

        // A repository can have such a name, and its second line is no command.
        let odd = "shop/x\nlet g:ran = 1";
        fs::write(home.path.join(odd), "odd\n").unwrap();
        assert_eq!(pick(odd, &[]), pane);
        assert!(show(&pane)["file"].as_str().unwrap().ends_with(odd));
        assert_eq!(editors.lua(&pane, "vim.g.ran == nil"), "true");

        // An empty pane asks what goes in it, so the file goes there.
        assert_eq!(editors.edit("shop/b.txt", &["--reuse"]), editors.first);
    });
}

#[test]
fn a_preview_has_the_lines_around_a_place_and_never_what_nobody_can_read() {
    let lines: String = (1..=200).map(|n| format!("\tline {n}\n")).collect();
    let long = "x".repeat(3 << 20) + "\nend\n";
    let (home, folder) = shop(&[
        ("a.txt", &lines),
        ("long", &long),
        ("bin", "a\0b"),
        ("e", ""),
    ]);
    let _server = home.serve();
    let preview = |file: &str, more: &[&str]| {
        home.call(
            &[
                &["pick", "preview", folder.join(file).to_str().unwrap()],
                more,
            ]
            .concat(),
        )
    };
    let shown = preview("a.txt", &["--line", "100"]);
    assert_eq!(
        (&shown["first"], &shown["rows"][40]),
        (&json!(60), &json!("    line 100"))
    );
    assert_eq!(shown["rows"].as_array().unwrap().len(), 80);
    // The file can be shorter by now.
    for line in ["900", "9000000000000000000"] {
        assert_eq!(preview("a.txt", &["--line", line])["rows"], json!([]));
    }
    let shown = preview("long", &[]);
    assert_eq!(shown["rows"], json!(["x".repeat(240), "end"]));
    assert_eq!(preview("bin", &[])["is"], "binary");
    assert_eq!(preview("e", &[])["rows"], json!([]));
    let (_, reason, _) = home.fails(&["pick", "preview", folder.to_str().unwrap()]);
    assert_eq!(reason, "system");
}

// ---- Folders ----

#[test]
fn the_folders_in_a_folder_are_listed_and_a_wrong_one_is_refused() {
    let (home, folder) = shop(&[
        ("b/x", ""),
        ("A/x", ""),
        ("a file", ""),
        (".git/x", ""),
        ("deep/er/x", ""),
        ("bad\u{1b}[2J/x", ""),
    ]);
    symlink(folder.join("deep/er"), folder.join("link")).unwrap();
    symlink(folder.join("a file"), folder.join("link to a file")).unwrap();
    symlink("/nowhere", folder.join("lost")).unwrap();
    fs::create_dir(folder.join("locked")).unwrap();
    fs::set_permissions(folder.join("locked"), Permissions::from_mode(0o000)).unwrap();
    let server = home.serve();
    let list = |folder: &Path, more: &[&str]| {
        let folder = folder.to_str().unwrap();
        pick(&home, &[&["folders", "--folder", folder], more].concat())
    };
    let shown = list(&folder, &[]);
    let names = ["A", "b", "bad\u{fffd}[2J", "deep", "link", "locked"];
    assert_eq!(texts(&shown), names);
    let path = folder.to_str().unwrap();
    assert_eq!(shown["folder"], path);
    assert_eq!(shown["rows"][0]["file"], format!("{path}/A"));
    assert_eq!(shown["cut"], false);
    assert_eq!(texts(&list(&folder, &["--all"]))[0], ".git");

    // As the window asks, which does not know the home folder.
    let mut client = server.client();
    let mut ask = |folder: String| client.call("pick.folders", json!({ "folder": folder }));
    let own = ask("~".to_owned()).unwrap().result["folder"].clone();
    let own = own.as_str().unwrap();
    assert!(Path::new(own).is_absolute());
    let up = ask(format!("{path}/link/..")).unwrap().result;
    assert_eq!(up["folder"], format!("{path}/deep"));
    for (wrong, reason) in [
        (format!("{path}/nowhere"), Reason::Folder),
        (format!("{path}/a file"), Reason::Folder),
        (format!("{path}/locked"), Reason::Folder),
        ("shop".to_owned(), Reason::InvalidParams),
    ] {
        assert_eq!(ask(wrong.clone()).err(), Some(reason), "{wrong}");
    }
    fs::set_permissions(folder.join("locked"), Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_folder_with_very_many_folders_is_cut() {
    let (home, folder) = shop(&[]);
    for at in 0..5010 {
        fs::create_dir(folder.join(at.to_string())).unwrap();
    }
    let _server = home.serve();
    let shown = pick(&home, &["folders", "--folder", folder.to_str().unwrap()]);
    assert!(shown["cut"] == true && texts(&shown).len() <= 5000);
}

/// The words of a preview that have this highlight.
fn painted(home: &Home, file: &Path, line: &str, name: &str) -> Vec<String> {
    let file = file.to_str().unwrap();
    let rows = home.call(&["pick", "preview", file, "--line", line])["rows"].take();
    let colours = home.call(&["pick", "colours", file, "--line", line])["colours"].take();
    let marks = colours["marks"].as_array().unwrap().iter().filter(|mark| {
        let highlight = mark[3].as_u64().unwrap() as usize;
        colours["highlights"][highlight]["name"] == name
    });
    let word = |mark: &Value| {
        let at = |n: usize| mark[n].as_u64().unwrap() as usize;
        let row = rows[at(0)].as_str().unwrap().chars();
        row.skip(at(1)).take(at(2) - at(1)).collect()
    };
    marks.map(word).collect()
}

/// Lua has its parser from Neovim itself. TOML has none there, so it has the colours of `syntax/toml.vim`.
#[test]
fn a_preview_has_the_colours_of_an_editor_that_runs_and_nobody_sees_it_there() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let home = &editors.home;
        let shop = home.path.join("shop");
        let filler = "\tprint('é', 1) -- note\n".repeat(100);
        // Only its start says that all of this is a comment.
        let comment = format!("--[[\n{filler}]]\n");
        write(
            &shop,
            &[
                ("a.lua", &filler),
                ("long.lua", &comment),
                ("slow.lua", &"x".repeat(100 << 10)),
                ("what.unknown", "local a = 1\n"),
                ("a.toml", &"a = 'é' # note\n".repeat(300)),
                // The first line is too long for colours, and those after it have theirs.
                ("wide.toml", &format!("# {}\n# note\n", "x".repeat(500))),
                // Nonsense that takes Neovim's older colours seconds.
                ("slow.ts", &format!("{}\n", "\"a\\".repeat(130)).repeat(80)),
            ],
        );
        fs::write(shop.join("latin.lua"), b"local a = '\xe9'\n").unwrap();
        let comments = |file: &str, line| painted(home, &shop.join(file), line, "Comment");
        assert_eq!(comments("a.lua", "1"), [""; 0], "no editor runs");
        // A Neovim that is slow, such as on a busy machine, gives none.
        let some = |file: &str, line| {
            let mut found = Vec::new();
            eventually("colours", || {
                found = comments(file, line);
                !found.is_empty()
            });
            found
        };

        let init = setup_folder(home).join("init.vim");
        let events = "let g:events = []\nautocmd BufAdd,BufNew,BufEnter,BufReadPost,FileType,Syntax,OptionSet,\
                      WinNew,WinEnter,BufWipeout,BufDelete * call add(g:events, expand('<amatch>'))\n";
        fs::write(init, format!("{SETUP}{events}")).unwrap();
        // Some syntax files run commands that they make from the text, so none may see a text that nobody opened.
        let sees = "if getline(1) != ''\n call add(g:events, 'it sees the text')\nendif\n";
        write(&setup_folder(home), &[("syntax/toml.vim", sees)]);
        let pane = editors.edit("shop/a.txt", &[]);
        let state = "vim.json.encode({vim.fn.execute('ls!'), vim.fn.execute('messages'), vim.fn.getjumplist(), \
                     vim.fn.undotree().seq_last, vim.b.changedtick, vim.fn.getreg('#'), vim.g.events})";
        let before = editors.lua(&pane, state);
        assert_eq!(some("a.lua", "50"), vec!["-- note"; 80]);
        assert_eq!(some("long.lua", "1")[0], "--[[");
        let inside = some("long.lua", "60");
        assert_eq!(
            (inside.len(), &inside[0][..]),
            (80, "    print('é', 1) -- note")
        );
        assert_eq!(some("a.toml", "250"), vec!["# note"; 80]);
        assert_eq!(some("wide.toml", "1"), ["# note"]);
        for plain in [
            "latin.lua",
            "slow.lua",
            "slow.ts",
            "what.unknown",
            "gone.lua",
        ] {
            let file = shop.join(plain);
            let found = home.call(&["pick", "colours", file.to_str().unwrap()]);
            assert_eq!(found["colours"]["marks"], json!([]), "{plain}");
        }
        assert_eq!(comments("a.lua", "18446744073709551615"), [""; 0]);
        assert_eq!(editors.lua(&pane, state), before);

        // One that does something else holds nobody up, and gives colours again after it.
        let busy = ":lua vim.fn.writefile({}, vim.env.HOME .. '/busy') \
                    while not vim.uv.fs_stat(vim.env.HOME .. '/go') do vim.uv.sleep(20) end";
        editors.type_text(&pane, busy);
        editors.press(&pane, &["enter"]);
        eventually("it is busy", || home.path.join("busy").exists());
        // It is busy until this has all three, so none of them waited for it. The quickest says how long Kea takes, and
        // not how busy the computer is.
        let took = (0..3).map(|_| {
            let start = Instant::now();
            assert_eq!(comments("a.lua", "1"), [""; 0]);
            start.elapsed()
        });
        let quickest = took.min().unwrap();
        assert!(quickest < Duration::from_secs(2), "{quickest:?}");
        fs::write(home.path.join("go"), "").unwrap();
        eventually("colours again", || comments("a.lua", "1").len() == 80);
    });
}

// ---- Text ----

#[test]
fn a_line_is_shown_around_its_match() {
    let far = format!("\t{}é Needle needle", "x".repeat(5000));
    let huge = format!("needle\n{}\nneedle\n", "y".repeat(2 << 20));
    let (home, _) = shop(&[
        ("a", "one\n\t  zwei ü needle\r\n"),
        ("bb", &far),
        ("ccc", "needle\0 in a binary\n"),
        ("dddd", &huge),
    ]);
    let _server = home.serve();
    let picked = pick(&home, &["text", "needle", "--folder", "shop"]);
    let row = &picked["rows"][0];
    assert_eq!(row["text"], "zwei ü needle");
    assert_eq!((&row["line"], &row["column"]), (&json!(2), &json!(11)));
    assert_eq!(row["marks"], json!([[7, 13]]));
    let row = &picked["rows"][1];
    let text = row["text"].as_str().unwrap();
    assert!(
        text.ends_with("é Needle needle") && text.len() < 100,
        "{text}"
    );
    assert_eq!(row["column"], 5004);
    assert_eq!(row["marks"].as_array().unwrap().len(), 2);
    // Nothing of the binary, and the other one up to its long line.
    assert_eq!(picked["rows"][2]["detail"], "dddd");
    assert_eq!(picked["total"], 3);
    // A large letter is only itself.
    let picked = pick(&home, &["text", "Needle", "--folder", "shop"]);
    assert_eq!(picked["total"], 1);
}

#[test]
fn a_text_that_ends_with_a_space_finds_the_end_of_a_line() {
    let (home, _) = shop(&[("a", "one word \nword two\nword\n")]);
    let _server = home.serve();
    let picked = pick(&home, &["text", "word ", "--folder", "shop"]);
    assert_eq!(texts(&picked), ["one word ", "word two"]);
    assert_eq!(marked(&picked), "word ");
}

#[test]
fn the_first_lines_come_and_not_the_fastest() {
    let (home, folder) = shop(&[]);
    for at in 0..300 {
        let file = folder.join(format!("{at:03}"));
        fs::write(file, "word\n".repeat(at % 7 * 10)).unwrap();
    }
    let _server = home.serve();
    let args = ["text", "word", "--folder", "shop", "--limit", "1000"];
    let first = pick(&home, &args);
    let places = first["rows"].as_array().unwrap().iter();
    let places: Vec<_> = places
        .map(|row| (row["detail"].as_str().unwrap(), row["line"].as_u64()))
        .collect();
    assert_eq!(places.len(), 1000);
    assert!(places.is_sorted());
    // The file with the last line that counts is there as a whole.
    let total = first["total"].as_u64().unwrap();
    assert!(
        (5000..5060).contains(&total) && first["cut"] == true,
        "{total}"
    );
    for _ in 0..5 {
        assert_eq!(pick(&home, &args), first);
    }
}

/// Nothing is read of it but its first bytes, which are zero.
#[test]
fn a_file_of_a_gigabyte_holds_nothing_up() {
    let (home, folder) = shop(&[("small", "word")]);
    File::create(folder.join("sparse"))
        .and_then(|file| file.set_len(1 << 30))
        .unwrap();
    let _server = home.serve();
    let begun = Instant::now();
    let picked = pick(&home, &["text", "word", "--folder", "shop"]);
    assert_eq!(picked["total"], 1);
    assert!(begun.elapsed() < Duration::from_secs(5), "{begun:?}");
}

// ---- As a window ----

pub fn open(client: &mut Client, source: PickSource) -> Result<Value, Reason> {
    client.ask(&Ask::OpenPick {
        source,
        project: Some(ProjectId(1)),
        all: false,
    })
}

pub fn query(client: &mut Client, number: u64, text: &str, first: u64, rows: u64) {
    let query = Query {
        number,
        text: text.to_owned(),
        first,
        rows,
    };
    client.send(&Tell::Query(query).encode().unwrap());
}

/// The next rows, and it checks that none is of an older query than one before.
pub fn picked(client: &mut Client) -> Picked {
    match client.next() {
        Some(FromServer::Event(Event::Picked(picked))) => picked,
        other => panic!("no rows: {other:?}"),
    }
}

/// The last rows of a query.
pub fn result(client: &mut Client, number: u64) -> Picked {
    let mut last = 0;
    loop {
        let picked = picked(client);
        assert!(picked.number >= last, "an older answer after a newer one");
        last = picked.number;
        if picked.number == number && picked.state != PickState::Runs {
            return picked;
        }
    }
}

fn names(picked: &Picked) -> Vec<&str> {
    picked.rows.iter().map(|row| row.text.as_str()).collect()
}

#[test]
fn a_window_gets_the_rows_that_it_shows() {
    let files: Vec<_> = (0..100).map(|at| format!("file-{at:02}")).collect();
    let files: Vec<_> = files.iter().map(|name| (name.as_str(), "word\n")).collect();
    let (home, _) = shop(&files);
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    let mut client = server.client();
    // Without a picker, it means nothing.
    query(&mut client, 1, "file", 0, 3);
    open(&mut client, PickSource::Files).unwrap();
    query(&mut client, 2, "", 0, 3);
    let all = result(&mut client, 2);
    assert_eq!((all.total, all.state), (100, PickState::Done));
    assert_eq!(names(&all), ["file-00", "file-01", "file-02"]);
    // It scrolls, also past the end.
    query(&mut client, 3, "", 98, 3);
    assert_eq!(names(&result(&mut client, 3)), ["file-98", "file-99"]);
    // As fast as nobody types.
    for (at, end) in (1..=7).enumerate() {
        query(&mut client, 4 + at as u64, &"file-42"[..end], 0, 1);
    }
    let last = result(&mut client, 10);
    assert_eq!(names(&last), ["file-42"]);
    assert_eq!(last.rows[0].marks, [(0, 7)]);
    // Another source takes its place, and nothing of the old one comes.
    open(&mut client, PickSource::Text).unwrap();
    query(&mut client, 11, "word", 10, 2);
    let lines = result(&mut client, 11);
    assert_eq!(lines.total, 100);
    assert_eq!(lines.rows[0].detail.as_deref(), Some("file-10"));
    assert_eq!(lines.rows[0].line, Some(1));
    client.send(&Tell::ClosePick {}.encode().unwrap());
    query(&mut client, 12, "word", 0, 2);
    // The next thing that comes is the answer.
    let nobody = client.ask(&Ask::OpenPick {
        source: PickSource::Files,
        project: Some(ProjectId(9)),
        all: false,
    });
    assert_eq!(nobody, Err(Reason::NoSuchProject));
    assert_eq!(
        open(&mut client, PickSource::Unknown),
        Err(Reason::InvalidParams)
    );
}

/// The list of a picker can be old.
#[test]
fn a_file_that_became_a_link_shows_nothing_from_outside() {
    let (home, folder) = shop(&[("a", "word"), ("b", "word")]);
    fs::write(home.path.join("outside"), "word of somebody else").unwrap();
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    let mut client = server.client();
    open(&mut client, PickSource::Text).unwrap();
    query(&mut client, 1, "word", 0, 5);
    assert_eq!(result(&mut client, 1).total, 2);
    fs::remove_file(folder.join("a")).unwrap();
    symlink("../outside", folder.join("a")).unwrap();
    query(&mut client, 2, "wor", 0, 5);
    let picked = result(&mut client, 2);
    assert_eq!((picked.total, names(&picked)), (1, vec!["word"]));
}

#[test]
fn a_folder_that_is_gone_is_named_and_a_long_name_leaves_rows_out() {
    let (home, folder) = shop(&[]);
    let mut deep = folder.clone();
    // A whole path has at most 1,024 bytes on macOS.
    for _ in 0..3 {
        deep.push("d".repeat(250));
    }
    fs::create_dir_all(&deep).unwrap();
    for at in 0..50 {
        File::create(deep.join(at.to_string())).unwrap();
    }
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    let mut client = server.client();
    open(&mut client, PickSource::Files).unwrap();
    query(&mut client, 1, "", 0, 50);
    let picked = result(&mut client, 1);
    assert_eq!(picked.total, 50);
    assert!(
        (1..50).contains(&picked.rows.len()),
        "{}",
        picked.rows.len()
    );
    fs::rename(&folder, home.path.join("moved")).unwrap();
    open(&mut client, PickSource::Files).unwrap();
    query(&mut client, 2, "", 0, 50);
    let picked = result(&mut client, 2);
    assert_eq!((picked.total, picked.missing.len()), (0, 1));
}

/// Text that no search is through with in less than a second.
#[cfg(target_os = "linux")]
fn slow_files(folder: &Path) {
    use std::io::Write;

    let line = "the quick brown fox jumps over the lazy dog\n".repeat(1 << 14);
    for at in 0..4 {
        let mut file = File::create(folder.join(format!("slow-{at}"))).unwrap();
        for _ in 0..200 {
            file.write_all(line.as_bytes()).unwrap();
        }
    }
}

/// How many threads of the server belong to a search.
#[cfg(target_os = "linux")]
fn searching(server: &crate::client::Server) -> usize {
    let tasks = fs::read_dir(format!("/proc/{}/task", server.process.id())).unwrap();
    let names = tasks.filter_map(|task| fs::read_to_string(task.ok()?.path().join("comm")).ok());
    names.filter(|name| name.trim() == "pick").count()
}

#[cfg(target_os = "linux")]
#[test]
fn a_new_letter_a_close_and_a_lost_client_stop_the_search() {
    use crate::client::eventually;

    let (home, folder) = shop(&[("needle", "needle\n")]);
    slow_files(&folder);
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    let mut client = server.client();
    open(&mut client, PickSource::Text).unwrap();
    query(&mut client, 1, "nothing has this", 0, 10);
    // It runs, and says so.
    while picked(&mut client).number != 1 {}
    let begun = Instant::now();
    query(&mut client, 2, "", 0, 10);
    assert_eq!(result(&mut client, 2).total, 0);
    let took = begun.elapsed();
    assert!(took < Duration::from_millis(500), "{took:?}");
    let ends = |how: &str| {
        let begun = Instant::now();
        eventually(how, || searching(&server) == 0);
        let took = begun.elapsed();
        assert!(took < Duration::from_secs(1), "{how}: {took:?}");
    };
    query(&mut client, 3, "nothing has this", 0, 10);
    eventually("it searches", || searching(&server) > 1);
    client.send(&Tell::ClosePick {}.encode().unwrap());
    ends("a close");
    open(&mut client, PickSource::Text).unwrap();
    query(&mut client, 4, "nothing has this", 0, 10);
    eventually("it searches", || searching(&server) > 1);
    drop(client);
    ends("a lost client");
    // The same for a command that somebody stops.
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    kea.args(["pick", "text", "nothing has this", "--folder", "shop"]);
    let mut kea = kea.spawn().unwrap();
    eventually("it searches", || searching(&server) > 1);
    kea.kill().unwrap();
    kea.wait().unwrap();
    ends("a stopped command");
}

#[cfg(target_os = "linux")]
#[test]
fn many_searches_at_once_share_their_threads() {
    use crate::client::eventually;

    let (home, folder) = shop(&[]);
    slow_files(&folder);
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    let mut clients: Vec<_> = (0..20)
        .map(|_| {
            let mut client = server.client();
            open(&mut client, PickSource::Text).unwrap();
            client
        })
        .collect();
    for client in &mut clients {
        query(client, 1, "nothing has this", 0, 5);
    }
    // All of them search: one thread that waits, and at least one that reads.
    eventually("they search", || searching(&server) >= 40);
    let most = (0..20).map(|_| {
        thread::sleep(Duration::from_millis(10));
        searching(&server)
    });
    // Without a limit for all, a machine with 24 cores has 13 for each.
    let most = most.max().unwrap();
    assert!(most <= 60, "{most}");
}

#[test]
fn twenty_searches_at_once_all_get_their_answer() {
    let files: Vec<_> = (0..2000).map(|at| format!("d{}/f{at}", at % 50)).collect();
    let files: Vec<_> = files.iter().map(|name| (name.as_str(), "word\n")).collect();
    let (home, _) = shop(&files);
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    thread::scope(|scope| {
        for at in 0..20 {
            let server = &server;
            scope.spawn(move || {
                let mut client = server.client();
                let source = [PickSource::Files, PickSource::Text][at % 2];
                open(&mut client, source).unwrap();
                query(&mut client, 1, ["f", "word"][at % 2], 0, 5);
                let picked = result(&mut client, 1);
                assert_eq!((picked.total, picked.rows.len()), (2000, 5));
            });
        }
    });
}

#[test]
fn a_server_has_a_limit_for_the_searches_of_all_clients() {
    let (home, _) = shop(&[("a", "word\n")]);
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    let mut clients: Vec<_> = (0..33).map(|_| server.client()).collect();
    let opened = clients.iter_mut().map(|c| open(c, PickSource::Files));
    let refused: Vec<_> = opened.filter_map(Result::err).collect();
    assert_eq!(refused, [Reason::NoRoom]);
}
