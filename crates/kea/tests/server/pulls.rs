//! The plugin `pr`, with a stand-in for `gh`: no test speaks with GitHub.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use kea_client::{Machine, MachineId, Profile, Role};
use kea_protocol::rpc::Reason;
use serde_json::{Value, json};

use crate::client::{Home, Server, eventually};
use crate::events::block_on;
use crate::machines::{Back, id_of, in_far_pane, without_ssh};
use crate::messages::DOES;
use crate::plugin::{gets_node, home_with_node, serve_with_login, write_program};
use crate::screens;
use crate::workers::tab;

const FOLDER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/pr");
const PULL: &str = "corner/shop#412";

/// It has two logins, `you` and `grace`. `you` is the active one, and there twice, as with a `GH_TOKEN`. `calls` has the arguments of each call. Keeps each
/// change that it gets in `changes`, one in a line, and the token of it in `tokens`. The file `says` has what it answers to
/// one, or else what goes wrong. `whole` is all of the pull request, when a test needs that. `head` is the newest commit, and `patch-<commit>` the change up to there.
const GH: &str = r#"
cd "$HOME"
printf '%s\n' "$*" >> calls
case "$*" in
"config get user --host github.com") cat active; exit ;;
"auth status --hostname github.com --json hosts --jq "*)
    [ ! -e down ] || exit 1
    printf '[{"login":"grace","active":false},{"login":"you","active":true},{"login":"you","active":false}]'; exit ;;
"auth token --hostname github.com --user you" | "auth token --hostname github.com --user grace")
    printf 'secret-of-%s\n' "$6"; exit ;;
"auth token "*) echo "no oauth token found for github.com account $6" >&2; exit 1 ;;
esac
[ -n "$GH_TOKEN" ] || { echo "no token" >&2; exit 1; }
case "$*" in
"api graphql --input -")
    request=$(cat)
    case "$request" in
    *'"mutation '*)
        printf '%s\n' "$request" >> changes
        printf '%s\n' "$GH_TOKEN" >> tokens
        while [ -e waits ]; do sleep 0.05; done
        [ -e says ] || { echo '{"data":{"done":{}}}'; exit 0; }
        cat says >&2; exit "$(cat code)" ;;
    *search\(*) echo '{"data":{"viewer":{"login":"you"},"s0":{"issueCount":2,"nodes":[]},"s1":{"issueCount":3,"nodes":[]}}}' ;;
    *) [ ! -e whole ] || { cat whole; exit; }
        printf '{"data":{"viewer":{"login":"you"},"repository":{"viewerPermission":"WRITE","viewerDefaultMergeMethod":"SQUASH","mergeCommitAllowed":false,"squashMergeAllowed":true,"rebaseMergeAllowed":true,"pullRequest":{"id":"PR_1","headRefOid":"%s"}}}}' "$(cat head)" ;;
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
    has("active", "you");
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

/// A merge with the wrong login is the mistake that this must never make.
#[test]
fn a_command_works_with_the_login_that_it_names_and_with_no_other_one() {
    let (home, server) = begins();
    let read = |name: &str| fs::read_to_string(home.path.join(name)).unwrap_or_default();
    let last = |name: &str| read(name).lines().last().unwrap_or_default().to_owned();
    let says = |args: &[&str]| {
        let said = home.call(args)["text"].clone();
        serde_json::from_str::<Value>(said.as_str().unwrap()).unwrap()
    };
    let both = json!([{"account": "you", "active": true}, {"account": "grace", "active": false}]);
    assert_eq!(says(&["pr", "accounts"]), both);

    home.call(&["pr", "comment", PULL, "Hi", "--account", "grace"]);
    assert_eq!(last("tokens"), "secret-of-grace");
    home.call(&["pr", "comment", PULL, "Hi"]);
    assert_eq!(last("tokens"), "secret-of-you");
    // Never the active one in the place of one that is gone.
    let count = read("tokens").lines().count();
    let gone = home.fails(&["pr", "merge", PULL, "aaa", "--account", "eve"]);
    assert!(gone.2.contains("Not signed in to GitHub"), "{}", gone.2);
    assert_eq!(read("tokens").lines().count(), count);

    // Nor one that was active before, when it does not say which ones there are.
    fs::write(home.path.join("active"), "grace").unwrap();
    fs::write(home.path.join("down"), "").unwrap();
    let unknown = home.fails(&["pr", "comment", PULL, "Hi"]);
    assert!(unknown.2.contains("which login is active"), "{}", unknown.2);
    assert_eq!(read("tokens").lines().count(), count);
    fs::write(home.path.join("active"), "you").unwrap();
    fs::remove_file(home.path.join("down")).unwrap();

    // What waits for the review of one does not go with that of the other.
    let draft = ["pr", "draft", PULL, "total.ts", "3", "Of grace"];
    home.call(&[&draft[..], &["--account", "grace"]].concat());
    assert_eq!(drafts(&home), [] as [Value; 0]);
    let of_grace = says(&["pr", "drafts", PULL, "--account", "grace"]);
    assert_eq!(of_grace["all"][0]["text"], "Of grace");

    // Nor has the page of one what the other read.
    home.call(&["pr", "open", PULL, "--account", "grace"]);
    let mut window = server.client();
    let mut page = |account: &str| {
        let asks = json!({"plugin": "pr", "account": account, "memory": true});
        let shown = window.call("plugin.view", asks).unwrap().result;
        serde_json::from_str::<Value>(shown["memory"].as_str().unwrap()).unwrap()
    };
    let (own, of_grace) = (page("you"), page("grace"));
    assert_eq!((&own["account"], own.get("open")), (&json!("you"), None));
    assert_eq!(of_grace["open"]["pull"], PULL);

    // The token is in no argument, and the login of the terminals stays.
    let calls = read("calls");
    assert!(
        !calls.contains("secret") && !calls.contains("switch"),
        "{calls}"
    );
    let kept = fs::read_to_string(home.folder().join("plugin-state/pr.json")).unwrap();
    assert!(!kept.contains("secret"), "{kept}");
}

/// They had no login before, and somebody wrote them.
#[test]
fn comments_that_waited_before_there_were_logins_stay_with_the_active_one() {
    let (home, server) = begins();
    home.call(&["pr", "draft", PULL, "total.ts", "3", "Why?"]);
    server.kill();
    let path = home.folder().join("plugin-state/pr.json");
    let now: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let before = json!({"drafts": now["accounts"]["you"]});
    fs::write(&path, before.to_string()).unwrap();
    let _server = serve_with_login(&home);
    eventually("they are there again", || drafts(&home).len() == 1);
}

/// It opens a pull request there and hears nothing of what is local, as from `agent.list`. The page is one for all windows,
/// so the one of its own computer has all agents at the same time.
#[test]
fn a_computer_of_the_account_hears_of_no_local_agent_on_the_page_of_a_login() {
    let (far, server) = screens::home();
    let _server = without_ssh(&far, server);
    let home = far.path.join("near");
    fs::create_dir_all(home.join("bin")).unwrap();
    let has = |name: &str, text: &str| fs::write(home.join(name), text).unwrap();
    has("active", "you");
    has("head", "aaa");
    has("patch-aaa", FIRST);
    let none = json!({"nodes": []});
    let pull = json!({
        "id": "PR_1", "url": "https://github.com/corner/shop/pull/412", "title": "Tax", "body": "",
        "state": "OPEN", "isDraft": false, "createdAt": "2026-12-29T10:00:00Z", "author": {"login": "mira"},
        "baseRefName": "main", "baseRefOid": "base", "headRefName": "country-tax", "headRefOid": "aaa",
        "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "commits": {"totalCount": 0, "nodes": []},
        "files": {"pageInfo": {"hasNextPage": false}, "nodes": []}, "reviewThreads": none,
        "timelineItems": {"pageInfo": {"hasPreviousPage": false}, "edges": []},
    });
    let repository = json!({"viewerPermission": "READ", "pullRequest": pull});
    let whole = json!({"data": {"viewer": {"login": "grace"}, "repository": repository}});
    has("whole", &whole.to_string());
    has("bin/gh", &format!("#!/bin/sh\n{GH}\n"));
    fs::set_permissions(home.join("bin/gh"), fs::Permissions::from_mode(0o700)).unwrap();
    has(
        ".bash_profile",
        &format!("export PATH={}:$PATH\n", home.join("bin").display()),
    );
    gets_node(&home.join("state/kea-near"));
    let back = Back::new(&far);
    let added = back.near.kea(&["plugin", "add", FOLDER]);
    assert!(added.status.success(), "{added:?}");

    // One in a local project there, and one that works there for a project of the computer that asks.
    let agent = far.path.join("agent.sh");
    let is_agent = "printf '\\033]7501;state=working:app=claude\\033\\\\'; exec sleep 1000";
    fs::write(&agent, is_agent).unwrap();
    let agent = agent.to_str().unwrap();
    let near = |args: &[&str]| -> Value {
        let ran = back.near.kea(&[&["--json"], args].concat());
        assert!(ran.status.success(), "{ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    };
    near(&["project", "new", "--local", "secret-project"]);
    let new = ["tab", "new", "secret-project", "--name", "secret-agent"];
    let hidden = near(&[&new[..], &["--", "sh", agent]].concat())["pane"].clone();
    let lead = tab(&far, DOES);
    let new = format!(
        "\"$KEA_BIN\" tab new --on {} --name prices -- sh {agent}",
        back.host
    );
    let said = in_far_pane(&far, lead, "starts", &new);
    eventually("both agents are there", || {
        let agents = near(&["agent", "list"])["agents"].as_array().map(Vec::len);
        assert!(agents <= Some(2), "{said}");
        agents == Some(2)
    });

    let id = MachineId::try_from(id_of(&back.near)).ok().unwrap();
    let profile = Profile::choose(Some(far.profile().into())).unwrap();
    let mut machine = Machine::of_account(&profile, "The big Mac", &id).unwrap();
    machine.through(far.socket());
    block_on(async {
        let link = machine.wait_for(&id, Role::App, |_| {}).await.unwrap();
        let connection = link.connection();
        let calls = async |command: &str, args: Value| {
            let args = args.as_object().unwrap().clone();
            let called = connection.call(command.to_owned(), args).await;
            called.map(|called| called.result)
        };
        let runs = async |how: &str, command: &str, args: Value| {
            let args = args.to_string();
            let asks =
                json!({"plugin": "pr", "account": "grace", "command": command, "args": args});
            calls(how, asks).await
        };
        let page = async || {
            let asks = json!({"plugin": "pr", "account": "grace", "memory": true});
            let shown = calls("plugin.view", asks).await.ok().unwrap();
            shown["memory"].as_str().unwrap().to_owned()
        };
        let names = |page: &str| {
            let page: Value = serde_json::from_str(page).unwrap();
            let agents = page["open"]["agents"].as_array().unwrap().iter();
            let mut names: Vec<_> = agents.map(|agent| agent["name"].clone()).collect();
            names.sort_by_key(Value::to_string);
            names
        };
        let opened = runs("plugin.press", "open", json!({"pull": PULL})).await;
        assert!(opened.is_ok());
        // A computer that is in the settings hears of all.
        assert_eq!(names(&page().await), ["prices", "secret-agent"]);

        let changes = connection.subscribe_account(None).await;
        assert!(changes.is_ok());
        let shown = page().await;
        assert_eq!(names(&shown), ["prices"]);
        assert!(!shown.contains("secret-"), "{shown}");
        let answer = runs("plugin.answer", "agents", json!({"pull": PULL})).await;
        let answer = answer.ok().unwrap()["text"].to_string();
        assert!(
            answer.contains("prices") && !answer.contains("secret-"),
            "{answer}"
        );
        for pane in [hidden, json!(999)] {
            let send = json!({"pull": PULL, "pane": pane, "text": "Hi"});
            let sent = runs("plugin.press", "send", send).await;
            let Err(kea_client::Error::Refused(refused)) = sent else {
                panic!("it is sent");
            };
            assert_eq!(refused.reason, Reason::NoSuchPane);
        }
    });

    // The window there, after all of this.
    let mut window = back.server.as_ref().unwrap().client();
    let asks = json!({"plugin": "pr", "account": "grace", "memory": true});
    let shown = window.call("plugin.view", asks).unwrap().result["memory"].to_string();
    assert!(
        shown.contains("secret-agent") && shown.contains("prices"),
        "{shown}"
    );
}

/// A line that is missing in `plugin.json` fails only when somebody needs it.
#[test]
fn the_plugin_may_run_each_line_that_it_has() {
    let read = |name: &str| fs::read_to_string(Path::new(FOLDER).join(name)).unwrap();
    let manifest: Value = serde_json::from_str(&read("plugin.json")).unwrap();
    let code = [
        "github.ts",
        "accounts.ts",
        "kea.ts",
        "patch.ts",
        "read.ts",
        "act.ts",
    ]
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
        "gh auth status ",
        "gh config ",
        "git -C ",
        "kea agent ",
        "kea pr ",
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
