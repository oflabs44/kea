//! The review of what changed in a worktree: the way through the files, the old lines, and the comments on them.

use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{Map, Value, json};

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
    let files = [("cart", CART), ("gone", "a\nb\n"), (STRANGE, &strange)];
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

        let works = agent(&editors, "tax", &tax);
        let opened = editors.home.call(&["editor", "review", &works]);
        assert_eq!(opened["files"], 4, "{opened}");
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
        assert!(!ran.exists(), "Kea started a program of the repository");
        git(&tax, &["status"]);
        assert!(ran.exists(), "and Git alone does start it");
        assert_eq!(all_of(&tax), before);

        for (more, why) in [
            ("nothing", "invalid_params"),
            ("--output=x", "invalid_params"),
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
        goes(&editors, pane, &[], "cart  2 of 4", 7);
        goes(&editors, pane, next, "logo  3 of 4, new", 1);
        goes(&editors, pane, next, "logo  3 of 4, new, seen", 1);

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

    block_on(async {
        let connection = open(home).await;
        let args = Map::from_iter([("pane".to_owned(), json!(pane.parse::<u64>().unwrap()))]);
        let answers = async {
            while home.client().state().questions.is_empty() {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            let question = home.client().state().questions[0].id.0.to_string();
            let asked = home.run(&["pick", "question", &question]);
            home.run(&["pick", "answer", &question, "--row", "1"]);
            asked
        };
        let sends = connection.call("comment.send".to_owned(), args);
        let (sent, asked) = tokio::join!(sends, answers);
        let first = &asked["rows"][0];
        assert_eq!(first["text"], "tax", "{asked}");
        let says = first["preview"].as_str().unwrap();
        let wanted = "1. cart:9 (these lines are deleted now)\n   > same\n   Why is it gone?\n";
        assert!(
            says.contains(wanted) && !says.contains("other folder"),
            "{says}"
        );
        assert_eq!(sent.unwrap().result["pane"].to_string(), works);
    });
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
