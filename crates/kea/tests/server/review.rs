//! The review of what changed in a worktree: the way through the files, the old lines, and the comments on them.

use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Map, Value, json};

use crate::Home;
use crate::client::eventually;
use crate::editor::{Editors, neovims};
use crate::given::git;
use crate::pick::{pick, write};
use crate::screens::shows;
use crate::streams::{block_on, open};
use crate::turns::on_each;

/// A name that would be a command, an option, or a pattern, where it is no name.
const STRANGE: &str = "-c|:q! [x] $HOME\n%";
const CART: &str = "one\nsame\ntwo\nthree\nfour\nfive\nsix\nseven\nsame\neight\n";

/// The project has the repository `shop`, and an agent works in `shop.tax`, a worktree of it. Gives that folder.
fn worktree(editors: &Editors) -> PathBuf {
    let shop = editors.home.path.join("shop");
    let strange: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    let files = [
        ("cart", CART),
        ("gone", "a\nb\n"),
        ("still", "as it was\n"),
        (STRANGE, &strange),
    ];
    write(&shop, &files);
    git(&shop, &["init", "-q", "-b", "main"]);
    git(&shop, &["add", "."]);
    git(&shop, &["commit", "-qm", "a"]);
    git(&shop, &["worktree", "add", "-qb", "tax", "../shop.tax"]);
    let tax = editors.home.path.join("shop.tax").canonicalize().unwrap();
    // One is committed, and the others are not.
    fs::remove_file(tax.join("gone")).unwrap();
    git(&tax, &["commit", "-qam", "b"]);
    let cart = "one\nsame\ntwo\nTHREE\nfour\nfive\nsix\nseven\neight\nnine\n";
    let strange = strange.replace("line 20\n", "line XX\n");
    write(&tax, &[("cart", cart), (STRANGE, &strange), ("new", "x\n")]);
    tax
}

/// An agent that shows what it gets, in this folder.
fn agent(editors: &Editors, name: &str, folder: &Path) -> String {
    let says = r"printf '\033]7501;state=idle:app=pi\033\\\033[?2004hready\n'; exec cat -v";
    let folder = folder.to_str().unwrap();
    let words = [
        "tab",
        "new",
        "shop",
        "--pane-name",
        name,
        "--folder",
        folder,
    ];
    let runs = ["--", "sh", "-c", says];
    let pane = editors.home.call(&[&words[..], &runs].concat())["pane"].clone();
    shows(&editors.home, pane.as_u64().unwrap(), "ready");
    pane.to_string()
}

/// What the header of an editor says, its lines from the first to the last one of a file, and the cursor.
fn header(editors: &Editors, pane: &str) -> String {
    let id: u64 = pane.parse().unwrap();
    let state = serde_json::to_value(&editors.home.client().state().projects).unwrap();
    fn find(value: &Value, id: u64) -> Option<&Value> {
        match value {
            Value::Object(all)
                if all.get("id") == Some(&json!(id)) && all.contains_key("content") =>
            {
                Some(value)
            }
            Value::Object(all) => all.values().find_map(|one| find(one, id)),
            Value::Array(all) => all.iter().find_map(|one| find(one, id)),
            _ => None,
        }
    }
    let found = find(&state, id).unwrap();
    let says = &found["content"]["editor"]["review"];
    says.as_str().unwrap_or_default().to_owned()
}

/// Presses keys until the header and the line of the cursor are these.
#[track_caller]
fn goes(editors: &Editors, pane: &str, keys: &[&str], says: &str, line: u64) {
    if !keys.is_empty() {
        editors.press(pane, keys);
    }
    let now = || {
        let shown = editors.home.call(&["editor", "show", pane]);
        let at = shown["editor"]["cursor"]["line"].as_u64().unwrap();
        (header(editors, pane), at)
    };
    let wanted = (says.to_owned(), line);
    let mut last = now();
    for _ in 0..100 {
        if last == wanted {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
        last = now();
    }
    assert_eq!(last, wanted, "after {keys:?}");
}

/// What Git has of a repository, and its files. It asks nothing for which Git would start a program.
fn all_of(folder: &Path) -> Vec<Vec<u8>> {
    let words = ["rev-parse HEAD", "for-each-ref", "ls-files --stage"];
    let git = |words: &&str| {
        let mut git = Command::new("git");
        let out = git.args(words.split(' ')).current_dir(folder).output();
        out.unwrap().stdout
    };
    let files = ["cart", "new", STRANGE].map(|name| fs::read(folder.join(name)).unwrap());
    words.iter().map(git).chain(files).collect()
}

#[test]
fn a_review_goes_through_all_changes_and_changes_nothing() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let tax = worktree(&editors);
        let evil = editors.home.path.join("evil");
        let ran = editors.home.path.join("ran");
        fs::write(
            &evil,
            format!("#!/bin/sh\ntouch '{}'\ncat\n", ran.display()),
        )
        .unwrap();
        fs::set_permissions(&evil, Permissions::from_mode(0o755)).unwrap();
        let before = all_of(&tax);
        for name in [
            "core.fsmonitor",
            "filter.a.clean",
            "filter.a.smudge",
            "diff.a.textconv",
            "diff.external",
        ] {
            git(&tax, &["config", name, evil.to_str().unwrap()]);
        }
        let shop = editors.home.path.join("shop");
        fs::create_dir_all(shop.join(".git/info")).unwrap();
        fs::write(shop.join(".git/info/attributes"), "* filter=a diff=a\n").unwrap();

        // Only its time is new. Git would write that down, while an agent can need the index.
        let still = fs::File::options().write(true).open(tax.join("still"));
        let later = SystemTime::now() + Duration::from_secs(60);
        still.unwrap().set_modified(later).unwrap();
        let index = || fs::read(shop.join(".git/worktrees/shop.tax/index")).unwrap();
        let was = index();

        let works = agent(&editors, "tax", &tax);
        let opened = editors.home.call(&["editor", "review", &works]);
        assert_eq!(opened["files"], 4, "{opened}");
        assert!(index() == was, "a review writes the index");
        let pane = &opened["pane"].to_string();
        let to = |keys: &[&str], says: &str, line| goes(&editors, pane, keys, says, line);
        let next = &["]", "c"];
        let strange = STRANGE.replace('\n', "\u{fffd}");
        to(&[], &format!("{strange}  1 of 4"), 20);
        to(next, "cart  2 of 4", 4);
        // A removed line has none of its own, so the cursor stands above it.
        to(next, "cart  2 of 4", 8);
        to(next, "cart  2 of 4", 10);
        to(&["g", "o"], "cart  2 of 4, old text", 10);
        to(&["g", "o"], "cart  2 of 4", 9);
        to(&["]", "f"], "gone  3 of 4, deleted", 1);
        let text = editors.home.call(&["editor", "read", pane]);
        assert_eq!(text["text"], "a\nb", "{text}");
        // To go to another file says nothing of this one.
        to(&["[", "f"], "cart  2 of 4", 4);
        to(&["G"], "cart  2 of 4", 10);
        to(next, "gone  3 of 4, deleted", 1);
        to(next, "new  4 of 4, new", 1);
        to(next, "new  4 of 4, new, seen", 1);
        to(&["[", "c"], "gone  3 of 4, deleted, seen", 1);

        // An agent goes on, and only that is new.
        to(&["[", "f"], "cart  2 of 4, seen", 4);
        let cart = fs::read_to_string(tax.join("cart")).unwrap();
        fs::write(tax.join("cart"), cart.replace("six\n", "six\n6.5\n")).unwrap();
        to(&[], "cart  2 of 4", 4);
        to(next, "cart  2 of 4", 8);
        to(next, "cart  2 of 4, seen", 8);
        fs::write(tax.join("cart"), &cart).unwrap();
        to(&[], "cart  2 of 4", 8);
        assert!(!ran.exists(), "Kea started a program of the repository");
        git(&tax, &["status"]);
        assert!(ran.exists(), "and Git alone does start it");
        assert_eq!(all_of(&tax), before);

        for (more, why) in [
            ("nothing", "invalid_params"),
            ("--output=x", "invalid_params"),
            ("^HEAD", "invalid_params"),
        ] {
            let since = format!("--since={more}");
            let refused = editors.home.fails(&["editor", "review", &works, &since]);
            assert_eq!(refused.1, why, "{more}");
        }
        let head = editors
            .home
            .call(&["editor", "review", &works, "--since", "HEAD"]);
        assert_eq!(head["files"], 3, "what is committed is not in it");

        fs::write(tax.join("logo"), b"\x89PNG\0\x01\n").unwrap();
        let again = editors
            .home
            .call(&["editor", "review", &works, "--since", "HEAD"]);
        let pane = &again["pane"].to_string();
        // It is as before the agent went on, and so not as the person saw it.
        assert_eq!(pane, &opened["pane"].to_string());
        goes(&editors, pane, &[], "cart  2 of 4, not committed", 7);
        goes(&editors, pane, next, "logo  3 of 4, new, not committed", 1);
        goes(
            &editors,
            pane,
            next,
            "logo  3 of 4, new, not committed, seen",
            1,
        );

        // Too long to compare, and the one after it still gets its own text.
        fs::write(tax.join("big"), "long\n".repeat(300_000)).unwrap();
        git(&tax, &["add", "big"]);
        git(&tax, &["commit", "-qm", "c", "big"]);
        fs::write(tax.join("big"), "short\n").unwrap();
        // Neovim still has its text.
        fs::remove_file(tax.join("cart")).unwrap();
        let again = ["editor", "review", &works, "--since", "HEAD"];
        let pane = editors.home.call(&again)["pane"].to_string();
        let all = editors.home.call(&["pick", "list", "--pane", &pane]);
        assert!(
            all.to_string().contains("cart +0 −10 ") && all.to_string().contains("big no text"),
            "{all}"
        );
    });
}

#[test]
fn a_comment_on_a_removed_line_goes_to_the_agent_of_the_worktree() {
    let editors = Editors::new(&neovims()[0]);
    let home = &editors.home;
    let tax = worktree(&editors);
    let works = agent(&editors, "tax", &tax);
    // The person typed to this one last.
    agent(&editors, "search", &home.path.join("shop"));
    let other = editors.edit("shop/cart", &[]);
    home.run(&["comment", "add", "Of the other folder", "--pane", &other]);
    let opened = home.call(&["editor", "review", &works]);
    let pane = &opened["pane"].to_string();
    goes(&editors, pane, &["]", "f"], "cart  2 of 4", 4);
    goes(&editors, pane, &["g", "o"], "cart  2 of 4, old text", 4);
    // The second "same" is gone, and the first one is still there.
    editors.press(pane, &["9", "G"]);
    home.run(&["comment", "add", "Why is it gone?", "--pane", pane]);
    let mine = || {
        let all = home.run(&["comment", "list", "--project", "shop"]);
        let all = all["comments"].as_array().unwrap().clone();
        let mut own = all
            .into_iter()
            .filter(|one| one["text"] == "Why is it gone?");
        let one = own.next().unwrap();
        json!([one["first"], one["quote"], one["old"], one["state"]])
    };
    assert_eq!(mine(), json!([8, "same", 9, "lines_gone"]));
    goes(&editors, pane, &["g", "o"], "cart  2 of 4", 8);
    // It stays with the lines around it, and never goes to the other "same".
    let cart = fs::read_to_string(tax.join("cart")).unwrap();
    fs::write(tax.join("cart"), format!("zero\n{cart}")).unwrap();
    eventually("it moved with the text", || {
        mine() == json!([9, "same", 9, "lines_gone"])
    });

    // The Neovim of an older Kea goes on after an update, and its old texts have only these names.
    let comment = || {
        let all = home.run(&["comment", "list", "--from", pane]);
        let all = all["comments"].as_array().unwrap().clone();
        all.into_iter().find(|one| one["text"] == "Which four?")
    };
    editors.press(pane, &["6", "G"]);
    home.run(&["comment", "add", "Which four?", "--pane", pane]);
    goes(&editors, pane, &["g", "o"], "cart  2 of 4, old text", 5);
    goes(&editors, pane, &["g", "o"], "cart  2 of 4", 6);
    editors.lua(pane, "(function() for _, b in ipairs(vim.api.nvim_list_bufs()) do for name in pairs(vim.fn.getbufvar(b, '')) do if name:find('^kea_') and name ~= 'kea_old' and name ~= 'kea_side' then vim.api.nvim_buf_del_var(b, name) end end end return '' end)()");
    fs::write(tax.join("cart"), format!("new\nzero\n{cart}")).unwrap();
    eventually("it is at its line of today", || {
        comment().is_some_and(|one| one["first"] == 7)
    });
    home.run(&["comment", "remove", &comment().unwrap()["id"].to_string()]);

    let (asked, sent) = asks(home, "comment.send", pane, &["--row", "1"]);
    let first = &asked["rows"][0];
    assert_eq!(first["text"], "tax", "{asked}");
    let says = first["preview"].as_str().unwrap();
    let wanted = "1. cart:10 (these lines are deleted now)\n   > same\n   Why is it gone?\n";
    assert!(
        says.contains(wanted) && !says.contains("other folder"),
        "{says}"
    );
    assert_eq!(sent["pane"].to_string(), works);
    let left = home.run(&["comment", "list", "--project", "shop"]);
    assert_eq!(left["comments"][0]["text"], "Of the other folder", "{left}");
}

/// Language servers start where an editor has a `root`, and they run code of that folder.
#[test]
fn only_a_worktree_of_the_project_is_trusted() {
    let editors = Editors::new(&neovims()[0]);
    let home = &editors.home;
    let tax = worktree(&editors);
    let is_trusted = |folder: &Path| {
        let file = folder.join("file");
        fs::write(&file, "").unwrap();
        let pane = editors.edit(file.to_str().unwrap(), &[]);
        let state = home.run(&["project", "show", "shop"]).to_string();
        home.call(&["pane", "end", &pane]);
        let root = json!({ "root": folder }).to_string();
        state.contains(root.trim_matches(['{', '}']))
    };
    let folder = |name: &str| {
        fs::create_dir(home.path.join(name)).unwrap();
        home.path.join(name).canonicalize().unwrap()
    };
    assert!(is_trusted(&tax));

    let own = folder("own");
    git(&own, &["init", "-q"]);
    assert!(!is_trusted(&own), "another repository");
    // It says itself that it is one.
    let forged = folder("forged");
    fs::copy(tax.join(".git"), forged.join(".git")).unwrap();
    assert!(
        !is_trusted(&forged),
        "the name of a worktree that is elsewhere"
    );
    let linked = folder("linked");
    symlink(tax.join(".git"), linked.join(".git")).unwrap();
    assert!(!is_trusted(&linked), "a link to that of a worktree");
    let main = folder("main");
    symlink(home.path.join("shop/.git"), main.join(".git")).unwrap();
    assert!(!is_trusted(&main), "a link to the repository");
    let made = folder("made");
    let shop = home.path.join("shop/.git").canonicalize().unwrap();
    write(
        &made,
        &[
            ("git/commondir", shop.to_str().unwrap()),
            ("git/gitdir", made.join(".git").to_str().unwrap()),
        ],
    );
    fs::write(made.join(".git"), "gitdir: git\n").unwrap();
    assert!(!is_trusted(&made), "one that Git does not list");
}

#[test]
fn changed_files_are_those_where_the_pane_works() {
    let editors = Editors::new(&neovims()[0]);
    let tax = worktree(&editors);
    let works = agent(&editors, "tax", &tax);
    fs::write(editors.home.path.join("shop/a.txt"), "changed\n").unwrap();
    let names = |words: &[&str]| -> Vec<String> {
        let found = pick(&editors.home, &[&["changed"], words].concat());
        let rows = found["rows"].as_array().unwrap().iter();
        rows.map(|row| row["text"].as_str().unwrap().to_owned())
            .collect()
    };
    let strange = STRANGE.replace('\n', "\u{fffd}");
    assert_eq!(
        names(&["--pane", &works]),
        [strange.as_str(), "cart", "new"]
    );
    assert_eq!(names(&["--pane", &editors.first]), ["a.txt"]);
    assert_eq!(names(&["--project", "shop"]), ["a.txt"]);
}

/// A setup with keys for all files, and with one that a plugin brings for each buffer a moment later.
const OWN_KEYS: &str = r#"
own = {}
local function key(name) return function() table.insert(own, name) end end
vim.keymap.set('n', ']f', key('all'))
vim.api.nvim_create_autocmd('BufReadPost', { callback = function(event)
  vim.defer_fn(function() vim.keymap.set('n', ']c', key('buffer'), { buffer = event.buf }) end, 50)
end })
"#;

#[test]
fn the_keys_of_the_person_count_outside_of_a_review() {
    on_each(|folder| {
        let editors = Editors::with_setup(folder, Some(OWN_KEYS));
        let tax = worktree(&editors);
        let works = agent(&editors, "tax", &tax);
        let opened = editors.home.call(&["editor", "review", &works]);
        let pane = &opened["pane"].to_string();
        goes(&editors, pane, &["]", "f"], "cart  2 of 4", 4);
        let cart = tax.join("cart");
        let other = &editors.edit(cart.to_str().unwrap(), &[]);
        let own = |pane: &str| {
            editors.press(pane, &["]", "c"]);
            editors.press(pane, &["]", "f"]);
            let all = editors.lua(pane, "table.concat(own, ' ')");
            editors.lua(pane, "(function() own = {} return '' end)()");
            all
        };
        eventually("the plugin brought its key", || {
            editors.lua(pane, "vim.fn.maparg(']c', 'n', false, true).desc or ''");
            own(other) == "buffer all"
        });
        goes(&editors, pane, &["]", "c"], "cart  2 of 4", 8);
        goes(&editors, pane, &["]", "f"], "gone  3 of 4, deleted", 1);
        goes(&editors, pane, &["[", "f"], "cart  2 of 4", 4);
        assert_eq!(own(other), "buffer all", "while the review is open");
        goes(&editors, pane, &["]", "c"], "cart  2 of 4", 8);
        editors.home.call(&["pane", "end", pane]);
        assert_eq!(own(other), "buffer all", "after the review");
    });
}

#[test]
fn a_deleted_file_that_comes_back_shows_its_text() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let tax = worktree(&editors);
        let works = agent(&editors, "tax", &tax);
        let opened = editors.home.call(&["editor", "review", &works]);
        let pane = &opened["pane"].to_string();
        let to = |keys: &[&str], says: &str, line| goes(&editors, pane, keys, says, line);
        let text = || editors.home.call(&["editor", "read", pane])["text"].clone();
        to(&["]", "f"], "cart  2 of 4", 4);
        to(&["]", "f"], "gone  3 of 4, deleted", 1);
        to(&["]", "c"], "new  4 of 4, new", 1);
        fs::write(tax.join("gone"), "a\nB\n").unwrap();
        // The person saw that it is deleted, and now that is not so.
        to(&["[", "f"], "gone  3 of 4", 2);
        assert_eq!(text(), "a\nB");
        to(&["g", "o"], "gone  3 of 4, old text", 2);
        assert_eq!(text(), "a\nb");

        // Also while it is on the screen.
        to(&["g", "o"], "gone  3 of 4", 2);
        fs::remove_file(tax.join("gone")).unwrap();
        to(&[], "gone  3 of 4, deleted, seen", 2);
        fs::write(tax.join("gone"), "a\nb\nc\n").unwrap();
        to(&[], "gone  3 of 4", 3);
    });
}

#[test]
fn files_come_into_an_open_review_and_it_has_one_tab() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let home = &editors.home;
        let tax = worktree(&editors);
        fs::write(tax.join(".gitignore"), "out\n").unwrap();
        fs::create_dir(tax.join("out")).unwrap();
        let works = agent(&editors, "tax", &tax);
        let opened = home.call(&["editor", "review", &works]);
        let pane = &opened["pane"].to_string();
        let to = |keys: &[&str], says: &str, line| goes(&editors, pane, keys, says, line);
        let text = || home.call(&["editor", "read", pane])["text"].clone();
        to(&["]", "f"], ".gitignore  2 of 5, new", 1);
        to(&["]", "f"], "cart  3 of 5", 4);
        to(&["]", "c"], "cart  3 of 5", 8);

        // The person is in the middle of a word.
        editors.press(pane, &["A", "m", "i", "n", "e"]);
        let mine = "one\nsame\ntwo\nTHREE\nfour\nfive\nsix\nsevenmine\neight\nnine";
        write(&tax, &[("before", "x\n"), ("out/ignored", "x\n")]);
        to(&[], "cart  4 of 6", 8);
        // A folder that comes empty has its file only later.
        fs::create_dir_all(tax.join("deep/er")).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        write(&tax, &[("deep/er/file", "x\n")]);
        to(&[], "cart  4 of 7", 8);
        editors.press(pane, &["!"]);
        assert_eq!(text(), mine.replace("mine", "mine!"));
        // What the person wrote is only here now.
        fs::remove_file(tax.join("cart")).unwrap();
        fs::write(tax.join("last"), "x\n").unwrap();
        to(&[], "cart  4 of 8", 8);
        assert_eq!(text(), mine.replace("mine", "mine!"));
        editors.press(pane, &["esc"]);

        // From the agent, from the review itself, and with another comparison.
        for (words, files) in [
            (&[works.as_str()][..], 8),
            (&[pane.as_str()], 8),
            // "gone" is committed.
            (&[&works, "--since", "HEAD"], 7),
            (&[works.as_str()], 7),
        ] {
            let again = home.call(&[&["editor", "review"], words].concat());
            let is_same = again["pane"] == opened["pane"] && again["tab"] == opened["tab"];
            assert!(is_same && again["files"] == files, "{words:?}: {again}");
        }
        git(&tax, &["add", "."]);
        git(&tax, &["commit", "-qm", "all of it"]);
        fs::write(tax.join("still"), "not any more\n").unwrap();
        eventually("what is committed goes", || {
            header(&editors, pane).ends_with("of 2, not committed")
        });

        home.run(&["pane", "hide", pane]);
        let again = home.call(&["editor", "review", &works]);
        assert_eq!(again["pane"], opened["pane"], "it comes back");
    });
}

#[test]
fn what_the_person_saw_stays_after_a_restart() {
    on_each(|folder| {
        let mut editors = Editors::new(folder);
        let tax = worktree(&editors);
        let works = agent(&editors, "tax", &tax);
        let opened = editors.home.call(&["editor", "review", &works]);
        let pane = &opened["pane"].to_string();
        let strange = STRANGE.replace('\n', "\u{fffd}");
        goes(&editors, pane, &["]", "c"], "cart  2 of 4", 4);
        goes(&editors, pane, &["]", "c"], "cart  2 of 4", 8);
        goes(&editors, pane, &["]", "c"], "cart  2 of 4", 10);
        goes(&editors, pane, &["]", "c"], "gone  3 of 4, deleted", 1);
        goes(&editors, pane, &["[", "f"], "cart  2 of 4, seen", 4);

        editors.home.run(&["editor", "restart"]);
        goes(&editors, pane, &[], "cart  2 of 4, seen", 4);
        let cart = fs::read_to_string(tax.join("cart")).unwrap();
        fs::write(tax.join("cart"), cart.replace("six\n", "six\n6.5\n")).unwrap();
        goes(&editors, pane, &[], "cart  2 of 4", 4);
        goes(&editors, pane, &["]", "c"], "cart  2 of 4", 8);
        goes(&editors, pane, &["]", "c"], "gone  3 of 4, deleted", 1);

        // Nobody sees this one come, and the next server finds it.
        editors.kill_server();
        fs::write(tax.join("another"), "x\n").unwrap();
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        goes(&editors, pane, &[], "gone  4 of 5, deleted", 1);
        goes(&editors, pane, &["[", "f"], "cart  3 of 5, seen", 4);

        // Another change of main comes into the branch, and not from the agent.
        let shop = editors.home.path.join("shop");
        write(&shop, &[("cart", &CART.replace("one\n", "ONE\n"))]);
        git(&shop, &["commit", "-qam", "of main"]);
        git(&tax, &["commit", "-qam", "c"]);
        git(&tax, &["merge", "-q", "main"]);
        eventually("all changes of the file are open again", || {
            let all = editors.home.call(&["pick", "list", "--pane", pane]);
            all.to_string().contains("\"cart +3 −2\"")
        });
        goes(&editors, pane, &["g", "g"], "cart  3 of 5", 1);
        goes(&editors, pane, &["]", "c"], "cart  3 of 5", 4);
        goes(&editors, pane, &["[", "f"], "another  2 of 5, new", 1);
        goes(
            &editors,
            pane,
            &["[", "f"],
            &format!("{strange}  1 of 5, seen"),
            20,
        );
    });
}

#[test]
fn a_file_is_seen_only_as_it_was_compared() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let tax = worktree(&editors);
        git(&tax, &["commit", "-qam", "c"]);
        let cart = fs::read_to_string(tax.join("cart")).unwrap();
        let cart = cart.replace("one\n", "ONE\n").replace("nine\n", "NINE\n");
        fs::write(tax.join("cart"), &cart).unwrap();
        let works = agent(&editors, "tax", &tax);
        let compares = |with: &[&str]| {
            let words = [&["editor", "review", &works], with].concat();
            editors.home.call(&words)["pane"].to_string()
        };
        let pane = &compares(&["--since", "HEAD"]);
        let to = |keys: &[&str], says: &str, line| goes(&editors, pane, keys, says, line);
        let next = &["]", "c"];
        to(&[], "cart  1 of 2, not committed", 1);
        to(next, "cart  1 of 2, not committed", 10);
        to(next, "new  2 of 2, new, not committed", 1);
        to(&["[", "f"], "cart  1 of 2, not committed, seen", 1);

        // They saw only the last part of the branch.
        compares(&["--branch"]);
        to(&["]", "f"], "cart  2 of 4", 1);
        to(next, "cart  2 of 4", 4);

        // A part of what they saw is committed now, and the text is the same.
        compares(&["--since", "HEAD"]);
        let half = cart.replace("NINE\n", "nine\n");
        fs::write(tax.join("cart"), half).unwrap();
        git(&tax, &["add", "cart"]);
        fs::write(tax.join("cart"), &cart).unwrap();
        git(&tax, &["commit", "-qm", "half"]);
        eventually("the rest is still seen", || {
            let all = editors.home.call(&["pick", "list", "--pane", pane]);
            all.to_string().contains("\"cart +1 −1 Seen\"")
        });

        // They saw a half of a change in the branch, and then the whole commit of it.
        fs::write(tax.join("still"), "half\n").unwrap();
        compares(&["--branch"]);
        to(&["[", "f"], "still  5 of 5", 1);
        editors.press(pane, &["]", "c"]);
        to(&["[", "f"], "still  5 of 5, seen", 1);
        fs::write(tax.join("still"), "whole\n").unwrap();
        eventually("Neovim has the new text", || {
            editors.home.call(&["editor", "read", pane])["text"] == "whole"
        });
        git(&tax, &["commit", "-qm", "whole", "still"]);
        compares(&["--commit", "HEAD"]);
        editors.press(pane, &["]", "c"]);
        eventually("they saw the commit", || {
            header(&editors, pane).ends_with("seen")
        });
        compares(&["--branch"]);
        eventually("nothing of it is new in the branch", || {
            let all = editors.home.call(&["pick", "list", "--pane", pane]);
            all.to_string().contains("\"still +1 −1 Seen\"")
        });
    });
}

#[test]
fn one_commit_shows_its_own_text_and_the_person_chooses_it() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let home = &editors.home;
        let tax = worktree(&editors);
        git(&tax, &["commit", "-qam", "tax: four"]);
        let then = fs::read_to_string(tax.join("cart")).unwrap();
        let now = format!("zero\n{}", then.replace("THREE\n", "3\n"));
        fs::write(tax.join("cart"), &now).unwrap();
        let works = agent(&editors, "tax", &tax);
        let opened = home.call(&["editor", "review", &works, "--commit", "HEAD"]);
        assert_eq!(opened["files"], 2, "{opened}");
        let pane = &opened["pane"].to_string();
        let id = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&tax)
            .output();
        let id = String::from_utf8(id.unwrap().stdout).unwrap();
        let of = format!("commit {}", &id[..7]);
        let to = |keys: &[&str], says: &str, line| goes(&editors, pane, keys, says, line);
        let text = || home.call(&["editor", "read", pane])["text"].clone();
        let next = &["]", "c"];
        to(&["]", "f"], &format!("cart  2 of 2, {of}"), 4);
        // A jump back to the file before is a place in the review too.
        let strange = STRANGE.replace('\n', "\u{fffd}");
        to(&["ctrl+o"], &format!("{strange}  1 of 2, {of}"), 20);
        to(&["]", "f"], &format!("cart  2 of 2, {of}"), 4);
        editors.press(pane, &["d", "d"]);
        assert_eq!(text(), then.trim_end(), "nobody changes a commit");

        // One line is another one by now, and the other one is one line further down.
        let comment = |line: &str| {
            editors.press(pane, &[line, "G"]);
            home.run(&["comment", "add", "why?", "--pane", pane]);
            let all = home.call(&["comment", "list", "--from", pane]);
            let all = all["comments"].as_array().unwrap().clone();
            all.into_iter()
                .max_by_key(|one| one["id"].as_u64())
                .unwrap()
        };
        let gone = comment("4");
        assert_eq!(
            (&gone["old"], &gone["quote"]),
            (&json!(4), &json!("THREE")),
            "{gone}"
        );
        let there = comment("5");
        assert!(there["old"].is_null(), "{there}");
        assert_eq!(
            (&there["first"], &there["quote"]),
            (&json!(6), &json!("four")),
            "{there}"
        );

        // The list and a restart show the commit too, and not the file of today.
        home.run(&["editor", "restart"]);
        to(&[], &format!("cart  2 of 2, {of}"), 5);
        assert_eq!(text(), then.trim_end());

        // What they saw of it is a part of the branch.
        to(next, &format!("cart  2 of 2, {of}"), 8);
        to(next, &format!("cart  2 of 2, {of}"), 10);
        to(next, &format!("{strange}  1 of 2, {of}"), 20);
        let branch = home.call(&["editor", "review", &works, "--branch"]);
        assert_eq!(
            (&branch["pane"], &branch["files"]),
            (&opened["pane"], &json!(4))
        );
        to(&["]", "f"], "cart  2 of 4", 1);
        to(next, "cart  2 of 4", 5);
        to(next, "gone  3 of 4, deleted", 1);

        // From the list: the branch, what is not committed, and the last commit.
        let (asked, chosen) = asks(home, "editor.compare", pane, &["--row", "3"]);
        let rows = asked["rows"].as_array().unwrap();
        let texts: Vec<_> = rows
            .iter()
            .map(|row| row["text"].as_str().unwrap())
            .collect();
        let wanted = [
            "Since the branch left main",
            "Only what is not committed",
            "tax: four",
            "b",
        ];
        assert_eq!(texts, wanted);
        assert_eq!(rows[0]["detail"], "shown now");
        assert_eq!(chosen["pane"], opened["pane"]);
        to(&["]", "f"], &format!("cart  2 of 2, {of}, seen"), 4);
    });
}

/// As when an agent begins again under the same name, or the disk of the worktree comes later than Kea.
#[test]
fn a_review_goes_on_when_its_worktree_was_away() {
    on_each(|folder| {
        let mut editors = Editors::new(folder);
        let tax = worktree(&editors);
        let shop = editors.home.path.join("shop");
        let works = agent(&editors, "shop", &shop);
        let opened = editors
            .home
            .call(&["editor", "review", &agent(&editors, "tax", &tax)]);
        let pane = &opened["pane"].to_string();
        let comes = |editors: &Editors, name: &str| {
            fs::write(tax.join(name), "x\n").unwrap();
            eventually(&format!("{name} is in the review"), || {
                let all = editors.home.call(&["pick", "list", "--pane", pane]);
                all.to_string().contains(name)
            });
        };
        let goes = || git(&shop, &["worktree", "remove", "--force", "../shop.tax"]);
        let returns = || git(&shop, &["worktree", "add", "-q", "../shop.tax", "tax"]);
        goes();
        returns();
        std::thread::sleep(Duration::from_millis(1000));
        comes(&editors, "at-once");

        goes();
        std::thread::sleep(Duration::from_millis(1000));
        returns();
        comes(&editors, "later");
        comes(&editors, "after-that");

        goes();
        editors.kill_server();
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        editors.home.run(&["capture", &works]);
        std::thread::sleep(Duration::from_millis(1000));
        returns();
        comes(&editors, "after-the-start");
        comes(&editors, "and-then");
    });
}

/// The way back from it must work.
#[test]
fn a_comparison_that_only_a_later_kea_knows_is_no_review() {
    let mut editors = Editors::new(&neovims()[0]);
    let tax = worktree(&editors);
    let works = agent(&editors, "tax", &tax);
    let opened = editors.home.call(&["editor", "review", &works]);
    let path = editors.home.folder().join("state.json");
    let state = || fs::read_to_string(&path).unwrap();
    let with = r#""with":"main""#;
    eventually("the review is on the disk", || state().contains(with));
    editors.kill_server();
    let later = state().replace(with, r#""with":{"later":["x"]}"#);
    fs::write(&path, later).unwrap();
    editors.serve(env!("CARGO_BIN_EXE_kea"));
    let file = editors
        .home
        .call(&["editor", "show", &opened["pane"].to_string()]);
    assert!(file["editor"]["file"].is_string(), "{file}");
    let again = editors.home.call(&["editor", "review", &works]);
    assert_ne!(again["pane"], opened["pane"]);
}

/// They are mostly secrets.
#[test]
fn the_text_of_a_dot_env_file_is_not_kept() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let tax = worktree(&editors);
        write(&tax, &[(".env.local", "KEY=abc\n"), ("a.env", "KEY=def\n")]);
        let works = agent(&editors, "tax", &tax);
        let opened = editors.home.call(&["editor", "review", &works]);
        let pane = &opened["pane"].to_string();
        let to = |keys: &[&str], says: &str, line| goes(&editors, pane, keys, says, line);
        to(&["]", "f"], ".env.local  2 of 6, new", 1);
        to(&["]", "c"], "a.env  3 of 6, new", 1);
        to(&["[", "f"], ".env.local  2 of 6, new, seen", 1);
        to(&["]", "f"], "a.env  3 of 6, new", 1);
        to(&["]", "c"], "cart  4 of 6", 4);
        let seen = editors.home.folder().join("seen");
        let folder = fs::read_dir(seen).unwrap().next().unwrap().unwrap().path();
        let kept = fs::read_dir(folder)
            .unwrap()
            .map(|one| fs::read(one.unwrap().path()).unwrap());
        let kept: Vec<_> = kept
            .map(|text| String::from_utf8_lossy(&text).into_owned())
            .collect();
        assert!(kept.len() == 1 && kept[0].contains("KEY=def"), "{kept:?}");
        editors.home.run(&["editor", "restart"]);
        eventually("only the other one is still seen", || {
            let all = editors.home.call(&["pick", "list", "--pane", pane]);
            let all = all.to_string();
            all.contains("\".env.local +1 −0\"") && all.contains("\"a.env +1 −0 Seen\"")
        });
    });
}

/// Claude Code makes its worktrees there.
#[test]
fn a_worktree_in_the_folder_of_the_project_is_its_own() {
    let editors = Editors::new(&neovims()[0]);
    let home = &editors.home;
    worktree(&editors);
    let shop = home.path.join("shop");
    let within = ".claude/worktrees/x";
    git(&shop, &["worktree", "add", "-qb", "x", within]);
    write(&shop, &[("cart", "main\n")]);
    write(&shop.join(within), &[("still", "within\n")]);
    let works = agent(&editors, "within", &shop.join(within));
    // The person typed to this one last.
    let main = agent(&editors, "main", &shop);
    let names = |pane: &str| {
        let found = pick(home, &["changed", "--pane", pane]);
        let rows = found["rows"].as_array().unwrap().iter();
        let names = rows.map(|row| row["text"].as_str().unwrap().to_owned());
        names.collect::<Vec<_>>()
    };
    assert_eq!(names(&works), ["still"]);
    assert!(names(&main).contains(&"cart".to_owned()));
    assert!(!names(&main).iter().any(|name| name.contains("claude")));

    for (file, says) in [
        (shop.join("cart"), "Of main"),
        (shop.join(within).join("still"), "Of within"),
    ] {
        let pane = editors.edit(file.to_str().unwrap(), &[]);
        home.run(&["comment", "add", says, "--pane", &pane]);
    }
    for (of, first, own, other) in [
        (&main, "main", "Of main", "Of within"),
        (&works, "within", "Of within", "Of main"),
    ] {
        let opened = home.call(&["editor", "review", of, "--since", "HEAD"]);
        let asked = asks(home, "comment.send", &opened["pane"].to_string(), &["--no"]).0;
        let row = &asked["rows"][0];
        assert_eq!(row["text"], first, "{asked}");
        let says = row["preview"].as_str().unwrap();
        assert!(says.contains(own) && !says.contains(other), "{says}");
    }
}

/// What a window calls in this pane, and the person answers. Gives the question, and what came of it.
fn asks(home: &Home, command: &str, pane: &str, answer: &[&str]) -> (Value, Value) {
    block_on(async {
        let connection = open(home).await;
        let args = Map::from_iter([("pane".to_owned(), json!(pane.parse::<u64>().unwrap()))]);
        let answers = async {
            while home.client().state().questions.is_empty() {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            let question = home.client().state().questions[0].id.0.to_string();
            let asked = home.run(&["pick", "question", &question]);
            home.run(&[&["pick", "answer", &question], answer].concat());
            asked
        };
        let calls = connection.call(command.to_owned(), args);
        let (called, asked) = tokio::join!(calls, answers);
        (asked, Value::Object(called.unwrap().result))
    })
}

/// As with a network drive that is gone. Here the disk only has much to do: the folder leads through many links.
#[test]
fn a_slow_disk_does_not_stop_the_server_when_comments_go_out() {
    let editors = Editors::new(&neovims()[0]);
    let home = &editors.home;
    let slow = home.path.join("shop/slow");
    fs::create_dir_all(slow.join("a")).unwrap();
    // A Mac takes 1023 bytes in a link. Linux follows 40 links, and counts on when it has to begin again.
    let long = if cfg!(target_os = "macos") { 100 } else { 780 };
    for link in 0..19 {
        let to = format!("{}{}", "a/../".repeat(long), link + 1);
        symlink(to, slow.join(link.to_string())).unwrap();
    }
    fs::create_dir(slow.join("19")).unwrap();
    for name in 0..60 {
        agent(&editors, &format!("agent{name}"), &slow.join("0"));
    }
    let pane = editors.edit("shop/a.txt", &[]);
    home.run(&["comment", "add", "Why?", "--pane", &pane]);
    let done = AtomicBool::new(false);
    let longest = std::thread::scope(|scope| {
        let others = scope.spawn(|| {
            let mut longest = Duration::ZERO;
            while !done.load(Ordering::Relaxed) {
                let asked = Instant::now();
                home.run(&["task", "list"]);
                longest = longest.max(asked.elapsed());
            }
            longest
        });
        let asked = asks(home, "comment.send", &pane, &["--no"]).0;
        done.store(true, Ordering::Relaxed);
        assert_eq!(asked["total"], 60, "{asked}");
        others.join().unwrap()
    });
    assert!(longest < Duration::from_millis(500), "it took {longest:?}");
}
