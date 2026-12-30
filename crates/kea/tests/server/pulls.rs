//! The plugin `pr`, with a stand-in for `gh`: no test speaks with GitHub.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::client::{Home, Server, eventually};
use crate::plugin::{home_with_node, serve_with_login, write_program};

const FOLDER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/pr");
const PULL: &str = "corner/shop#412";

/// Keeps each change that it gets in `changes`, one in a line. The file `says` has what it answers to one, or else what
/// goes wrong. `head` is the newest commit, and `patch-<commit>` the change up to there.
const GH: &str = r#"
cd "$HOME"
case "$*" in
"api graphql --input -")
    request=$(cat)
    case "$request" in
    *'"mutation '*)
        printf '%s\n' "$request" >> changes
        while [ -e waits ]; do sleep 0.05; done
        [ -e says ] || { echo '{"data":{"done":{}}}'; exit 0; }
        cat says >&2; exit "$(cat code)" ;;
    *search\(*) echo '{"data":{"viewer":{"login":"you"},"s0":{"issueCount":2,"nodes":[]},"s1":{"issueCount":3,"nodes":[]}}}' ;;
    *) printf '{"data":{"viewer":{"login":"you"},"repository":{"viewerPermission":"WRITE","viewerDefaultMergeMethod":"SQUASH","mergeCommitAllowed":false,"squashMergeAllowed":true,"rebaseMergeAllowed":true,"pullRequest":{"id":"PR_1","headRefOid":"%s"}}}}' "$(cat head)" ;;
    esac ;;
*pulls/412*) printf 'base\t%s\n' "$(cat head)" ;;
*compare/base...*) commit=${2##*...}; cat "patch-$commit" ;;
*) echo "no such call: $*" >&2; exit 1 ;;
esac"#;

const FIRST: &str = "diff --git a/total.ts b/total.ts
--- a/total.ts
+++ b/total.ts
@@ -1,3 +1,4 @@
 one
--- two
+two
+three
 four
diff --git a/gone.ts b/gone.ts
deleted file mode 100644
--- a/gone.ts
+++ /dev/null
@@ -1 +0,0 @@
-was here
";
/// Two lines more at the beginning, and `three` is gone.
const SECOND: &str = "diff --git a/total.ts b/total.ts
--- a/total.ts
+++ b/total.ts
@@ -1,3 +1,5 @@
+new
+new
 one
--- two
+two
 four
diff --git a/gone.ts b/gone.ts
deleted file mode 100644
--- a/gone.ts
+++ /dev/null
@@ -1 +0,0 @@
-was here
";

fn begins() -> (Home, Server) {
    let home = home_with_node();
    write_program(&home, "gh", GH);
    let has = |name: &str, text: &str| fs::write(home.path.join(name), text).unwrap();
    has("head", "aaa");
    has("patch-aaa", FIRST);
    has("patch-bbb", SECOND);
    let server = serve_with_login(&home);
    // It can say that the view is not checked, when `kea-app` is missing.
    let added = home.kea(&["plugin", "add", FOLDER]);
    assert!(added.status.success(), "{added:?}");
    (home, server)
}

fn refuses(home: &Home, code: &str, says: &str) {
    fs::write(home.path.join("code"), code).unwrap();
    fs::write(home.path.join("says"), says).unwrap();
}

/// What GitHub was asked to change, the last one.
fn last_change(home: &Home) -> Value {
    let all = fs::read_to_string(home.path.join("changes")).unwrap();
    let last: Value = serde_json::from_str(all.lines().last().unwrap()).unwrap();
    last["variables"]["input"].clone()
}

fn drafts(home: &Home) -> Vec<Value> {
    let said = home.call(&["pr", "drafts", PULL])["text"].clone();
    let said: Value = serde_json::from_str(said.as_str().unwrap()).unwrap();
    said["all"].as_array().unwrap().clone()
}

#[test]
fn a_review_goes_as_one_request_for_the_commit_that_was_read_and_a_failure_keeps_the_drafts() {
    let (home, _server) = begins();
    let draft = |args: &[&str]| home.call(&[&["pr", "draft", PULL], args].concat());
    draft(&["total.ts", "3", "Why?", "--from", "2"]);
    // A removed line that looks like the head of a file.
    draft(&["total.ts", "2", "Good.", "--old"]);
    // From a removed line to the new ones.
    draft(&[
        "total.ts",
        "3",
        "Both?",
        "--from",
        "2",
        "--from-side",
        "old",
    ]);
    draft(&["gone.ts", "1", "Say \"why\" in $HOME", "--old"]);
    for (file, line) in [("total.ts", "9"), ("other.ts", "1")] {
        let why = home.fails(&["pr", "draft", PULL, file, line, "x"]).2;
        assert!(why.contains("The change of") || why.contains("does not change"));
    }

    for (code, says, why) in [
        (
            "4",
            "please run:  gh auth login",
            "Not signed in to GitHub. Run: gh auth login",
        ),
        (
            "1",
            "dial tcp: lookup api.github.com: no such host",
            "No connection to GitHub",
        ),
        (
            "1",
            "gh: API rate limit exceeded (HTTP 403)",
            "GitHub's limit is reached.",
        ),
    ] {
        refuses(&home, code, says);
        let said = home.fails(&["pr", "review", PULL, "aaa", "changes"]).2;
        // One line, with no place in the code.
        assert!(said.contains(why) && !said.contains(".ts:"), "{said}");
        assert_eq!(drafts(&home).len(), 4);
    }
    fs::remove_file(home.path.join("says")).unwrap();

    home.call(&[
        "pr",
        "review",
        PULL,
        "aaa",
        "changes",
        "--text",
        "Two things",
    ]);
    let threads = json!([
        {"path": "total.ts", "side": "RIGHT", "line": 3, "startLine": 2, "startSide": "RIGHT", "body": "Why?"},
        {"path": "total.ts", "side": "LEFT", "line": 2, "body": "Good."},
        {"path": "total.ts", "side": "RIGHT", "line": 3, "startLine": 2, "startSide": "LEFT", "body": "Both?"},
        {"path": "gone.ts", "side": "LEFT", "line": 1, "body": "Say \"why\" in $HOME"},
    ]);
    let review = json!({"pullRequestId": "PR_1", "commitOID": "aaa", "event": "REQUEST_CHANGES", "body": "Two things", "threads": threads});
    assert_eq!(last_change(&home), review);
    assert_eq!(drafts(&home), [] as [Value; 0]);
}

#[test]
fn a_draft_moves_with_its_lines_and_one_without_lines_does_not_go() {
    let (home, _server) = begins();
    for (line, text) in [("4", "Stays"), ("3", "Its line goes")] {
        home.call(&["pr", "draft", PULL, "total.ts", line, text]);
    }
    fs::write(home.path.join("head"), "bbb").unwrap();
    // Of the commit that was read: nobody asked for the new one.
    let review = |commit: &str| ["pr", "review", PULL, commit, "comment"].map(str::to_owned);
    let send = |commit: &str| home.fails(&review(commit).each_ref().map(String::as_str)).2;
    // GitHub would show them at the same numbers of the new one.
    let why = send("aaa");
    assert!(why.contains("Load the new commits first"), "{why}");
    let now = ["pr", "draft", PULL, "total.ts", "4", "Now", "--now"];
    let why = home.fails(&[&now[..], &["--commit", "aaa"]].concat()).2;
    assert!(why.contains("Load the new commits first"), "{why}");
    assert_eq!(drafts(&home).len(), 2);
    assert!(!home.path.join("changes").exists());
    let why = send("bbb");
    assert!(why.contains("Take it away first: 2 (total.ts)"), "{why}");
    assert_eq!(drafts(&home)[0]["line"], 5);
    assert_eq!(drafts(&home)[1].get("line"), None);
    home.call(&["pr", "undraft", PULL, "2"]);
    home.call(&["pr", "review", PULL, "bbb", "comment"]);
    let sent = last_change(&home);
    assert_eq!(
        (&sent["commitOID"], &sent["threads"][0]["line"]),
        (&json!("bbb"), &json!(5))
    );
}

/// Somebody pushed while the person wrote, and the page shows the new commit when they send it.
#[test]
fn a_comment_goes_to_the_same_words_of_a_newer_commit() {
    let (home, _server) = begins();
    fs::write(home.path.join("head"), "bbb").unwrap();
    fn draft<'a>(line: &'a str, more: &[&'a str]) -> Vec<&'a str> {
        let own = ["pr", "draft", PULL, "total.ts", line, "Why?"];
        [&own[..], &["--commit", "aaa", "--to", "bbb"], more].concat()
    }
    home.call(&draft("4", &[]));
    assert_eq!(drafts(&home)[0]["line"], 5);
    home.call(&draft("4", &["--now"]));
    let sent = last_change(&home);
    assert_eq!(
        (&sent["commitOID"], &sent["threads"][0]["line"]),
        (&json!("bbb"), &json!(5))
    );
    let why = home.fails(&draft("3", &["--now"])).2;
    assert!(why.contains("not in the new commit any more"), "{why}");
}

#[test]
fn a_merge_names_the_commit_that_was_read_and_takes_only_an_allowed_way() {
    let (home, _server) = begins();
    let why = home
        .fails(&["pr", "merge", PULL, "aaa", "--method", "merge"])
        .2;
    assert!(
        why.contains("This repository allows: squash, rebase"),
        "{why}"
    );
    assert!(!home.path.join("changes").exists());
    home.call(&["pr", "merge", PULL, "aaa"]);
    let merge = json!({"pullRequestId": "PR_1", "expectedHeadOid": "aaa", "mergeMethod": "SQUASH"});
    assert_eq!(last_change(&home), merge);
}

/// Without a place or a person, never everything that the person can see.
/// As a second press on the button does it, while the first one is on its way.
#[test]
fn a_review_that_is_sent_twice_goes_once() {
    let (home, _server) = begins();
    home.call(&["pr", "draft", PULL, "total.ts", "3", "Why?"]);
    let changes = || fs::read_to_string(home.path.join("changes")).unwrap_or_default();
    fs::write(home.path.join("waits"), "").unwrap();
    let review = || {
        let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
        kea.args(["pr", "review", PULL, "aaa", "comment"]);
        kea.spawn().unwrap()
    };
    let first = review();
    eventually("the first one is on its way", || !changes().is_empty());
    let second = review();
    // Long enough for the second one to reach GitHub too.
    std::thread::sleep(std::time::Duration::from_millis(500));
    fs::remove_file(home.path.join("waits")).unwrap();
    for mut kea in [first, second] {
        assert!(kea.wait().unwrap().success());
    }
    assert_eq!(changes().lines().count(), 1);
    assert_eq!(drafts(&home), [] as [Value; 0]);
}

#[test]
fn the_list_has_what_is_of_the_person_and_of_their_projects() {
    let (home, _server) = begins();
    let list = |words: &str| {
        let said = home.call(&["pr", "list", "--words", words])["text"].clone();
        let said: Value = serde_json::from_str(said.as_str().unwrap()).unwrap();
        (said["searched"].clone(), said["total"].clone())
    };
    let own = "is:pr (is:open) archived:false (review-requested:@me OR author:@me)";
    assert_eq!(list("is:open"), (json!([own]), json!(2)));

    let folder = home.path.join("shop");
    fs::create_dir(&folder).unwrap();
    let git = |args: &[&str]| {
        let did = home
            .command("git")
            .arg("-C")
            .arg(&folder)
            .args(args)
            .status();
        assert!(did.unwrap().success());
    };
    git(&["init", "-q"]);
    let url = "https://you:secret-1@github.com/corner/shop.git";
    git(&["remote", "add", "origin", url]);
    git(&[
        "remote",
        "add",
        "other",
        "ssh://git@example.com/corner/till",
    ]);
    let folder = folder.to_str().unwrap();
    home.run(&["project", "new", "--local", "shop", "--folder", folder]);
    let others =
        "is:pr (is:open) archived:false -review-requested:@me -author:@me (repo:corner/shop)";
    assert_eq!(list("is:open"), (json!([own, others]), json!(5)));
    // Who names a place wants just that.
    let named = json!(["is:pr is:open repo:corner/till"]);
    assert_eq!(list("is:open repo:corner/till").0, named);
}

/// A line that is missing in `plugin.json` fails only when somebody needs it.
#[test]
fn the_plugin_may_run_each_line_that_it_has() {
    let read = |name: &str| fs::read_to_string(Path::new(FOLDER).join(name)).unwrap();
    let manifest: Value = serde_json::from_str(&read("plugin.json")).unwrap();
    let code = ["github.ts", "kea.ts", "patch.ts", "read.ts", "act.ts"]
        .map(read)
        .join("\n");
    for line in manifest["run"].as_array().unwrap() {
        let line = line.as_str().unwrap();
        let quoted = line.replace('"', "\\\"");
        assert!(
            code.contains(line) || code.contains(&quoted),
            "nothing runs {line}"
        );
    }
    let begins = [
        "sh -c ",
        "gh api {",
        "gh run ",
        "git -C ",
        "kea agent ",
        "kea machine ",
        "kea project ",
        "kea message ",
    ];
    let has = |code: &str| {
        begins
            .iter()
            .map(|line| code.matches(line).count())
            .sum::<usize>()
    };
    let lines: BTreeSet<_> = manifest["run"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap())
        .collect();
    let inside = lines.iter().map(|line| has(line)).sum::<usize>();
    assert_eq!(has(&code), inside);
}
