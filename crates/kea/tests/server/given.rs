//! The rows of the picker that Neovim, its language servers, and Git have.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use kea_client::Wish;
use kea_protocol::client::{PickSource, PickState};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

use crate::client::eventually;
use crate::editor::Editors;
use crate::knows::editors;
use crate::pick::{open as open_pick, pick, picked, query, result, shop, write};
use crate::pictures::{Window, room};
use crate::streams::{block_on, open};
use crate::turns::on_each;

impl Editors {
    #[track_caller]
    fn picks(&self, words: &[&str]) -> Value {
        pick(&self.home, words)
    }

    /// The file, the line, and the column of the cursor. Empty while a busy editor does not answer.
    fn stands(&self, pane: &str) -> (String, u64, u64) {
        let shown = self.home.call(&["editor", "show", pane]);
        let (file, cursor) = (&shown["editor"]["file"], &shown["editor"]["cursor"]);
        let name = file
            .as_str()
            .unwrap_or_default()
            .rsplit('/')
            .next()
            .unwrap();
        let at = |what: &str| cursor[what].as_u64().unwrap_or_default();
        (name.to_owned(), at("line"), at("column"))
    }

    /// The window goes on meanwhile.
    async fn until_at(&self, pane: &str, file: &str, line: u64, column: u64) {
        let wanted = (file.to_owned(), line, column);
        let until = Instant::now() + Duration::from_secs(10);
        while self.stands(pane) != wanted {
            assert!(
                Instant::now() < until,
                "{:?}, not {wanted:?}",
                self.stands(pane)
            );
            sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Types as the person at this window.
async fn types(window: &mut Window, text: &str) {
    let keys: Vec<_> = text.chars().map(|key| key.to_string()).collect();
    let keys: Vec<_> = (keys.iter())
        .map(|key| if key == " " { "space" } else { key })
        .collect();
    window.press(&keys).await;
}

#[track_caller]
fn wants_list(window: &mut Window) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let wish = timeout(Duration::from_secs(5), window.clipboard.next()).await;
        assert_eq!(wish, Ok(Some(Wish::List)), "{caller}");
    }
}

/// One field of each row.
fn all(picked: &Value, field: &str) -> Vec<Value> {
    let rows = picked["rows"].as_array().unwrap().iter();
    rows.map(|row| row[field].clone()).collect()
}

#[test]
fn a_list_of_neovim_opens_in_the_picker_and_goes_on_from_there() {
    on_each(|folder| {
        let editors = editors(folder);
        editors.file("a.pull", "bad\nü漢 bad\n");
        editors.file("b.pull", "bad\n");
        editors.file("c.txt", "no\nü漢 bad\nbad\n");
        let pane = editors.edit("shop/a.pull", &[]);
        block_on(async {
            let own = Some(room((60, 20), (100, 30)));
            let mut window = Window::attach(&open(&editors.home).await, &pane, own).await;
            window.press(&["l"]).await;
            let grep = "vimgrep /bad/ shop/a.pull shop/c.txt";
            let grep = grep.replace(
                "shop",
                &editors.home.path.join("shop").display().to_string(),
            );
            types(&mut window, &format!(":silent {grep} | copen")).await;
            window.press(&["enter"]).await;
            wants_list(&mut window).await;
            // The list covers nothing.
            assert_eq!(editors.stands(&pane).0, "a.pull");
            let list = editors.picks(&["list", &pane]);
            assert_eq!(all(&list, "line"), [1, 2, 2, 3]);
            assert_eq!(all(&list, "detail"), ["a.pull", "a.pull", "c.txt", "c.txt"]);
            assert_eq!(list["rows"][0]["recommended"], json!(true));
            assert_eq!(list["rows"][1]["column"], json!(4));

            // The column counts, although nobody had the file open.
            let row = &list["rows"][2];
            let [file, column] = [&row["file"], &row["column"]];
            let (file, column) = (file.as_str().unwrap(), column.to_string());
            let to = ["--line", "2", "--column", &column, "--row", "3", "--reuse"];
            editors
                .home
                .call(&[&["edit", &pane, file][..], &to].concat());
            editors.until_at(&pane, "c.txt", 2, 4).await;
            types(&mut window, ":cnext").await;
            window.press(&["enter"]).await;
            editors.until_at(&pane, "c.txt", 3, 1).await;
            window.press(&["ctrl+o", "ctrl+o"]).await;
            editors.until_at(&pane, "a.pull", 1, 1).await;

            // What a language server found: two places are a list, and one opens.
            window.press(&["g", "r", "r"]).await;
            wants_list(&mut window).await;
            let list = editors.picks(&["list", &pane]);
            assert_eq!(all(&list, "line"), [1, 2]);
            // The symbols are the location list of this window, and the quickfix list stays as it is.
            window.press(&["g", "O"]).await;
            wants_list(&mut window).await;
            let list = editors.picks(&["list", &pane, "--query", "inner"]);
            assert_eq!(list["total"], json!(1), "{list:#}");
            window.press(&["c", "c"]).await;
            types(&mut window, "good").await;
            window.press(&["esc", "j", "g", "r", "r"]).await;
            editors.until_at(&pane, "a.pull", 2, 4).await;
        });
    });
}

#[test]
fn an_empty_list_of_errors_says_when_nobody_looked() {
    on_each(|folder| {
        let editors = editors(folder);
        let unknown = editors.picks(&["diagnostics", &editors.first]);
        let says = unknown["says"].as_str().unwrap();
        assert!(says.starts_with("No editor has a file"), "{says}");
        editors.file("a.pull", "good\nü漢 bad\n");
        editors.edit("shop/a.pull", &[]);
        let known = editors.picks(&["diagnostics", &editors.first]);
        assert_eq!(known["says"], Value::Null, "{known:#}");
        // By letters of its file and of its text.
        let one = editors.picks(&["diagnostics", &editors.first, "--query", "a.pull bad"]);
        assert_eq!(one["rows"][0]["marks"], json!([[8, 11]]));
        let row = &known["rows"][0];
        let place = ["kind", "detail", "line", "column", "text"].map(|field| row[field].clone());
        assert_eq!(
            json!(place),
            json!(["error", "a.pull", 2, 4, "this is bad"])
        );
        // One that nobody checks, and one that never answers.
        editors.edit("shop/a.txt", &[]);
        let known = editors.picks(&["diagnostics", &editors.first]);
        assert_eq!(
            known["says"],
            "Not known for a.txt: no language server runs for it."
        );
        assert_eq!(known["total"], 1);
        // The window has the errors that are there at once, and does not wait for the other server.
        editors.file("a.mute", "bad\n");
        editors.edit("shop/a.mute", &[]);
        let mut client = editors.server.as_ref().unwrap().client();
        open_pick(&mut client, PickSource::Diagnostics).unwrap();
        query(&mut client, 1, "", 0, 50);
        let first = (0..20)
            .map(|_| picked(&mut client))
            .find(|picked| picked.total > 0)
            .unwrap();
        assert_eq!(first.state, PickState::Runs);
        assert!(first.says.unwrap().starts_with("Not known for a.mute"));
    });
}

#[test]
fn symbols_come_as_one_types_and_never_those_of_the_letters_before() {
    on_each(|folder| {
        let editors = editors(folder);
        let none = editors.picks(&["symbols", "x", "--pane", &editors.first]);
        assert!(
            none["says"].as_str().unwrap().starts_with("No editor"),
            "{none:#}"
        );
        editors.file("a.pull", "good\nü漢 bad\n");
        let pane = editors.edit("shop/a.pull", &[]);
        let found = editors.picks(&["symbols", "shop", "--pane", &pane]);
        let row = &found["rows"][0];
        let place = ["text", "kind", "detail", "line", "column"].map(|field| row[field].clone());
        assert_eq!(
            json!(place),
            json!(["shopName1", "Function", "lib1.pull", 2, 3])
        );
        assert_eq!(found["says"], Value::Null);
        let outline = editors.picks(&["outline", "--pane", &pane]);
        assert_eq!(all(&outline, "text"), ["Outer", "inner"]);
        let within = [0, 1].map(|at| outline["rows"][at]["within"].clone());
        assert_eq!(json!(within), json!([null, "Outer"]));
        let many = editors.picks(&["symbols", "many", "--pane", &pane]);
        assert_eq!((&many["total"], &many["cut"]), (&json!(5000), &json!(true)));

        let mut client = editors.server.as_ref().unwrap().client();
        open_pick(&mut client, PickSource::Symbols).unwrap();
        for (number, text) in ["slow", "slowe", "slower", "quick"].into_iter().enumerate() {
            query(&mut client, number as u64, text, 0, 50);
            thread::sleep(Duration::from_millis(150));
        }
        let last = result(&mut client, 3);
        assert_eq!(last.rows[0].text, "quickName1");
        assert_eq!(editors.lua(&pane, "_G.cancelled"), "3");
        // One that never answers takes away nothing of the others.
        editors.file("a.dead", "x\n");
        editors.edit("shop/a.dead", &[]);
        let found = editors.picks(&["symbols", "shop", "--pane", &pane]);
        assert_eq!(found["total"], 1);
        assert_eq!(
            found["says"],
            "dead did not answer in time, so more can be missing."
        );
    });
}

fn git(folder: &Path, words: &[&str]) {
    let mut git = Command::new("git");
    git.args(["-c", "user.name=a", "-c", "user.email=a@example.org"])
        .args(words);
    git.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(folder);
    let out = git.output().unwrap();
    assert!(out.status.success(), "{words:?}: {out:?}");
}

#[test]
fn git_says_what_changed_and_starts_no_program_of_the_repository() {
    let (home, folder) = shop(&[
        ("kept", "a"),
        ("gone", "a"),
        ("sub/a b", "a"),
        ("lib/x", "a"),
    ]);
    let _server = home.serve();
    home.call(&["project", "new", "--local", "shop", "--folder", "shop"]);
    let refused = pick(&home, &["changed", "--project", "shop"]);
    assert_eq!(refused["says"], "This project is in no Git repository.");
    git(&folder, &["init", "-q"]);
    git(&folder, &["add", "."]);
    git(&folder, &["commit", "-qm", "a"]);
    let evil = home.path.join("evil");
    fs::write(
        &evil,
        format!("#!/bin/sh\ntouch {}/ran\ncat\n", home.path.display()),
    )
    .unwrap();
    fs::set_permissions(&evil, Permissions::from_mode(0o755)).unwrap();
    let evil = evil.to_str().unwrap();
    for name in ["core.fsmonitor", "filter.a=b.clean", "filter.a=b.process"] {
        git(&folder, &["config", name, evil]);
    }
    git(&folder, &["config", "filter.a=b.required", "true"]);
    write(
        &folder,
        &[
            (".gitattributes", "* filter=a=b\n"),
            ("sub/a b", "b"),
            ("new\nline\u{1b}", "b"),
        ],
    );
    // The same size and another time: Git has to read it again.
    fs::write(folder.join("lib/x"), "b").unwrap();
    fs::remove_file(folder.join("gone")).unwrap();
    let found = pick(&home, &["changed", "--project", "shop"]);
    let kinds = |row: &Value| {
        format!(
            "{} {}",
            row["kind"].as_str().unwrap(),
            row["text"].as_str().unwrap()
        )
    };
    let rows: Vec<_> = found["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(kinds)
        .collect();
    let wanted = [
        "new .gitattributes",
        "deleted gone",
        "changed lib/x",
        "new new\u{fffd}line\u{fffd}",
        "changed sub/a b",
    ];
    assert_eq!(rows, wanted, "{found:#}");
    assert_eq!(
        found["rows"][3]["file"],
        json!(folder.join("new\nline\u{1b}"))
    );
    assert_eq!(found["rows"][1]["file"], Value::Null);
    assert!(!home.path.join("ran").exists());
}

#[test]
fn what_nobody_could_say_is_never_an_empty_list() {
    on_each(|folder| {
        let editors = editors(folder);
        editors.file("a.pull", "good\n");
        let pane = editors.edit("shop/a.pull", &[]);
        let known = editors.picks(&["diagnostics", &editors.first]);
        assert_eq!(known["says"], Value::Null, "{known:#}");
        // The person did not save, and an agent wrote an error to the disk.
        editors.type_text(&pane, "x");
        editors.file("a.pull", "bad\n");
        let known = editors.picks(&["diagnostics", &editors.first]);
        let says = known["says"].as_str().unwrap_or_default();
        assert!(says.starts_with("a.pull is newer on the disk"), "{known:#}");
        // Neovim does something else.
        editors.type_text(&pane, ":lua vim.uv.sleep(4000)");
        editors.press(&pane, &["enter"]);
        let known = editors.picks(&["diagnostics", &editors.first]);
        let says = known["says"].as_str().unwrap_or_default();
        assert!(says.starts_with("An editor does not answer"), "{known:#}");
    });
}

#[test]
fn symbols_of_a_server_that_still_reads_the_project_say_so() {
    on_each(|folder| {
        let editors = editors(folder);
        editors.file("a.late", "good\n");
        let pane = editors.edit("shop/a.late", &[]);
        let found = editors.picks(&["symbols", "shop", "--pane", &pane]);
        assert_eq!(found["total"], 1, "{found:#}");
        assert_eq!(
            found["says"],
            "late is still at work, so more can be missing."
        );
    });
}

#[test]
fn a_row_of_a_list_that_changed_goes_where_the_row_said() {
    on_each(|folder| {
        let editors = editors(folder);
        editors.file("a.txt", "1\n2\n3\n4\n");
        let pane = editors.edit("shop/a.txt", &[]);
        let set = |lines: &str| {
            let list = format!(
                "vim.fn.setqflist(vim.tbl_map(function(line) return {{ bufnr = 1, lnum = line, col = 1 }} end, {{ {lines} }}))"
            );
            let list = list.replace("bufnr = 1", "filename = vim.api.nvim_buf_get_name(0)");
            editors.lua(&pane, &list);
        };
        set("2, 3");
        let list = editors.picks(&["list", &pane]);
        assert_eq!(all(&list, "line"), [2, 3]);
        let file = list["rows"][1]["file"].as_str().unwrap();
        // A second `:grep` ended meanwhile.
        set("4, 1");
        let to = ["--line", "3", "--column", "1", "--row", "2", "--reuse"];
        editors
            .home
            .call(&[&["edit", &pane, file][..], &to].concat());
        assert_eq!(editors.stands(&pane), ("a.txt".to_owned(), 3, 1));
        assert_eq!(editors.lua(&pane, "vim.fn.getqflist({ idx = 0 }).idx"), "1");
        // One that names only a file. A window needs a line, or it takes the text for the name.
        let only = "vim.fn.setqflist({ { filename = 'only.txt', text = 'M', valid = 1 } })";
        editors.lua(&pane, only);
        let list = editors.picks(&["list", &pane]);
        assert_eq!(all(&list, "line"), [1], "{list:#}");
    });
}

#[test]
fn a_command_gives_the_list_of_the_pane_that_it_names() {
    on_each(|folder| {
        let editors = editors(folder);
        editors.file("a.txt", "1\n2\n");
        editors.file("b.txt", "1\n2\n");
        let one = editors.edit("shop/a.txt", &[]);
        let two = editors.edit("shop/b.txt", &["--direction", "right"]);
        for (pane, says) in [(&one, "one"), (&two, "two")] {
            editors.type_text(pane, &format!(":lgetexpr ['{says}'] | lopen"));
            editors.press(pane, &["enter"]);
        }
        for (pane, says) in [(&one, "one"), (&two, "two")] {
            eventually("its own list", || {
                all(&editors.picks(&["list", pane]), "text") == [says]
            });
        }
    });
}
