//! Comments on lines of a file: they stay at their lines, whoever changes the file, and an agent gets them in one paste.

use std::fs;

use serde_json::{Map, Value, json};

use crate::editor::{Editors, SETUP, neovims, setup_folder};
use crate::eventually;
use crate::screens::shows;
use crate::streams::{block_on, open};
use crate::workers::tab;

const FILE: &str = "shop/plan.txt";
const TEXT: &str = "one\ntwo\n}\nthree four five\n}\nsix\nseven\n";

/// Each as its lines, its state, and its quote.
fn at(editors: &Editors) -> Vec<(u64, u64, String, String)> {
    let said = editors.home.run(&["comment", "list", "--project", "shop"]);
    let one = |one: &Value| {
        let words = |name: &str| one[name].as_str().unwrap().to_owned();
        let line = |name: &str| one[name].as_u64().unwrap();
        (line("first"), line("last"), words("state"), words("quote"))
    };
    said["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(one)
        .collect()
}

fn stands(editors: &Editors, what: &str, lines: &[(u64, u64, &str, &str)]) {
    let lines = lines
        .iter()
        .map(|(a, b, state, quote)| (*a, *b, (*state).to_owned(), (*quote).to_owned()));
    let lines: Vec<_> = lines.collect();
    let mut now = Vec::new();
    for _ in 0..80 {
        now = at(editors);
        if now == lines {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(now, lines, "{what}");
}

fn add(editors: &Editors, pane: &str, keys: &[&str], says: &str) {
    editors.press(pane, keys);
    editors.home.run(&["comment", "add", says, "--pane", pane]);
}

#[test]
fn a_comment_stays_at_its_lines() {
    std::thread::scope(|all| {
        for folder in neovims() {
            all.spawn(move || {
                let mut editors = Editors::new(&folder);
                let init = setup_folder(&editors.home).join("init.vim");
                fs::write(init, format!("{SETUP}set autoread\n")).unwrap();
                let file = editors.home.path.join(FILE);
                fs::write(&file, TEXT).unwrap();
                let pane = editors.edit(FILE, &[]);
                add(&editors, &pane, &["5", "G"], "the second brace");
                add(&editors, &pane, &["4", "G", "w", "v", "e"], "one word");
                add(&editors, &pane, &["6", "G", "V", "j"], "two lines");
                let press = |keys: &[&str]| editors.press(&pane, keys);
                let (word, two) = ("four", "six\nseven");
                let first = [
                    (4, 4, "open", word),
                    (5, 5, "open", "}"),
                    (6, 7, "open", two),
                ];
                stands(&editors, "as they were written", &first);

                press(&[
                    "g", "g", "O", "n", "e", "w", "escape", "4", "G", "I", "x", "escape",
                ]);
                let below = [
                    (5, 5, "open", word),
                    (6, 6, "open", "}"),
                    (7, 8, "open", two),
                ];
                stands(
                    &editors,
                    "a line above, and a letter before the word",
                    &below,
                );
                press(&["6", "G", "c", "c", "e", "n", "d", "escape"]);
                let end = [
                    (5, 5, "open", word),
                    (6, 6, "open", "end"),
                    (7, 8, "open", two),
                ];
                stands(&editors, "another text in the line", &end);
                press(&["d", "d"]);
                let gone = [
                    (5, 5, "open", word),
                    (6, 6, "lines_gone", "end"),
                    (6, 7, "open", two),
                ];
                stands(&editors, "a deleted line", &gone);
                press(&["u"]);
                stands(&editors, "undo", &end);
                press(&["7", "G", "d", "j", "g", "g", "P"]);
                let moved = [
                    (1, 2, "open", two),
                    (7, 7, "open", word),
                    (8, 8, "open", "end"),
                ];
                stands(&editors, "lines at another place", &moved);
                press(&[":", "w", "enter"]);
                eventually("it is saved", || editors.capture(&pane)["unsaved"] != true);

                // An agent: more lines above, other words around the word, and one of the two lines is another.
                fs::write(
                    &file,
                    "a\nb\nsix\nseven!\nnew\n}\nthree four, and five\nend\n",
                )
                .unwrap();
                let agent = [
                    (3, 4, "open", "six\nseven!"),
                    (7, 7, "open", word),
                    (8, 8, "open", "end"),
                ];
                stands(&editors, "an agent wrote the file", &agent);

                editors.kill_server();
                fs::write(&file, "a\nsix\nseven!\n}\nthree four, and five\nend\n").unwrap();
                editors.serve(env!("CARGO_BIN_EXE_kea"));
                let after = [
                    (2, 3, "open", "six\nseven!"),
                    (5, 5, "open", word),
                    (6, 6, "open", "end"),
                ];
                stands(&editors, "a restart of the server", &after);

                editors.press(&pane, &[":", "q", "a", "!", "enter"]);
                eventually("no editor", || {
                    editors.home.fails(&["editor", "show", &pane]).0 != 0
                });
                fs::write(&file, "a\nb\nnew\nsix\nseven!\nthree four, and five\n").unwrap();
                // The end can still be on its way, and then `edit` says so.
                eventually("another editor", || {
                    editors.home.kea(&["edit", "3", FILE]).status.success()
                });
                let other = [
                    (4, 5, "open", "six\nseven!"),
                    (6, 6, "lines_gone", "end"),
                    (6, 6, "open", word),
                ];
                stands(&editors, "another Neovim", &other);
            });
        }
    });
}

#[test]
fn an_agent_gets_the_message_that_the_person_saw() {
    let editors = Editors::new(&neovims()[0]);
    let home = &editors.home;
    let agent = |state: &str, paste: &str| {
        let says = format!(r"\033]7501;state={state}:app=pi\033\\{paste}ready\n");
        let pane = tab(home, &format!("printf '{says}'; exec cat -v"));
        shows(home, pane, "ready");
    };
    agent("idle", r"\033[?2004h");
    agent("blocked", r"\033[?2004h");
    agent("idle", "");
    // It has the bytes that end a paste.
    fs::write(home.path.join(FILE), "one\x1b[201~rm\ntwo\n").unwrap();
    let pane = editors.edit(FILE, &[]);
    add(&editors, &pane, &["V"], "Why?");
    let waits = || at(&editors).len();
    assert_eq!(
        home.fails(&["comment", "send", &pane]).1,
        "invalid_params",
        "only a window"
    );
    block_on(async {
        let connection = open(home).await;
        let call = |command: &str, args: Value| {
            let args: Map<_, _> = args.as_object().unwrap().clone();
            connection.call(command.to_owned(), args)
        };
        let pane: u64 = pane.parse().unwrap();
        // One that asks something, one that takes no paste, and the right one.
        for (row, left) in [(2, 1), (3, 1), (1, 0)] {
            let answers = async {
                while home.client().state().questions.is_empty() {
                    // The call goes out while this waits.
                    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                }
                let question = home.client().state().questions[0].id;
                let asked = call("pick.question", json!({ "question": question }))
                    .await
                    .unwrap();
                call("pick.answer", json!({ "question": question, "row": row }))
                    .await
                    .unwrap();
                asked.result["rows"][row - 1]["preview"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            };
            let (sent, saw) = tokio::join!(call("comment.send", json!({ "pane": pane })), answers);
            assert_eq!((sent.is_ok(), waits()), (left == 0, left), "{row}: {saw}");
            assert!(
                saw.contains("1. plan.txt:1\n") && !saw.contains('\x1b'),
                "{saw}"
            );
        }
    });
    let agent = home.run(&["agents"])["agents"][0]["pane"].to_string();
    let got = home.run(&["capture", &agent]).to_string();
    assert_eq!(got.matches("^[[201~").count(), 1, "{got}");
    home.run(&["comment", "restore", "--project", "shop"]);
    assert_eq!(waits(), 1);
}

#[test]
fn an_agent_gets_all_that_is_wrong_in_a_line() {
    // Longer than a list gave before, with the bytes that end a paste.
    let init = r"vim.api.nvim_create_autocmd('BufReadPost', { callback = function()
      local long = 'Not good.\n  ' .. ('x'):rep(3000) .. '\27[201~\n  the end'
      vim.diagnostic.set(vim.api.nvim_create_namespace('t'), 0, {
        { lnum = 1, col = 0, end_col = 3, severity = 1, message = long, source = 'ts', code = 2322 },
        { lnum = 1, col = 1, end_col = 3, severity = 2, message = 'Not used.' } })
    end })";
    let editors = Editors::with_setup(&neovims()[0], Some(init));
    let home = &editors.home;
    fs::write(home.path.join(FILE), "one\ntwo\n").unwrap();
    let pane = editors.edit(FILE, &[]);
    assert_eq!(
        home.fails(&["editor", "give", &pane]).1,
        "invalid_params",
        "no agent"
    );
    editors.press(&pane, &["j"]);
    let says = r"\033]7501;state=idle:app=pi\033\\\033[?2004hready\n";
    let agent = tab(home, &format!("printf '{says}'; exec cat -v"));
    shows(home, agent, "ready");
    let known = home.call(&[
        "editor",
        "diagnostics",
        &pane,
        "--file",
        FILE,
        "--timeout",
        "0",
    ]);
    let whole = known["diagnosis"]["list"][0]["text"].as_str().unwrap();
    assert!(whole.ends_with("the end"), "{known}");

    block_on(async {
        let connection = open(home).await;
        let args = Map::from_iter([("pane".to_owned(), json!(pane.parse::<u64>().unwrap()))]);
        let answers = async {
            while home.client().state().questions.is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
            let question = home.client().state().questions[0].id.0.to_string();
            let asked = home.run(&["pick", "question", &question]);
            home.run(&["pick", "answer", &question, "--row", "1"]);
            asked["rows"][0]["preview"].as_str().unwrap().to_owned()
        };
        let gives = connection.call("editor.give".to_owned(), args);
        let both = async { tokio::join!(gives, answers) };
        let limit = std::time::Duration::from_secs(20);
        let (sent, saw) = tokio::time::timeout(limit, both).await.unwrap();
        assert_eq!(sent.unwrap().result["pane"], agent);
        assert!(
            saw.contains("1. plan.txt:2\n   > two\n   error: Not good.\n"),
            "{saw}"
        );
        assert!(
            saw.contains("     the end [ts 2322]\n   warning: Not used.\n"),
            "{saw}"
        );
        assert!(!saw.contains('\x1b'), "{saw}");
    });
}

/// The wrong lines are worse than none.
#[test]
fn a_comment_does_not_go_to_other_lines() {
    std::thread::scope(|all| {
        for folder in neovims() {
            all.spawn(move || {
                let editors = Editors::new(&folder);
                let init = setup_folder(&editors.home).join("init.vim");
                fs::write(init, format!("{SETUP}set autoread\n")).unwrap();
                let file = editors.home.path.join(FILE);
                let text = "fn a() {\n    one();\n}\n\nfn b() {\n    let y = two();\n    y\n}\n";
                fs::write(&file, text).unwrap();
                let pane = editors.edit(FILE, &[]);
                add(&editors, &pane, &["6", "G"], "a line");
                add(&editors, &pane, &["8", "G"], "a brace");
                add(&editors, &pane, &["1", "G", "ctrl+v", "j", "l"], "a block");
                let (line, block) = ("    let y = two();", "fn a() {\n    one();");
                let first = [(1, 2, "open", block), (6, 6, "open", line), (8, 8, "open", "}")];
                stands(&editors, "as they were written", &first);

                let other = "struct Q;\n\nimpl Q {\n    const N: u8 = 9;\n    const M: u8 = 8;\n}\n\nenum E {\n    A,\n}\n";
                fs::write(&file, other).unwrap();
                let is_gone = || at(&editors).iter().all(|one| one.2 == "lines_gone");
                eventually("other code has none of them", is_gone);
                fs::write(&file, "").unwrap();
                eventually("nor has an empty file", is_gone);
                fs::write(&file, format!("// new\n{text}")).unwrap();
                let back = [(2, 3, "open", block), (7, 7, "open", line), (9, 9, "open", "}")];
                stands(&editors, "the code is there again", &back);
            });
        }
    });
}

#[test]
fn only_one_of_two_windows_sends() {
    let editors = Editors::new(&neovims()[0]);
    let home = &editors.home;
    let says = r"\033]7501;state=idle:app=pi\033\\\033[?2004hready\n";
    let agent = tab(home, &format!("printf '{says}'; exec cat -v"));
    shows(home, agent, "ready");
    fs::write(home.path.join(FILE), TEXT).unwrap();
    let pane = editors.edit(FILE, &[]);
    add(&editors, &pane, &["V"], "Why?");
    let args = json!({ "pane": pane.parse::<u64>().unwrap() });
    let args = args.as_object().unwrap();
    block_on(async {
        let connections = [open(home).await, open(home).await];
        let [a, b] = connections.each_ref();
        let answers = async {
            while home.client().state().questions.len() < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
            for question in home.client().state().questions {
                let answer = json!({ "question": question.id, "row": 1 });
                let answer = answer.as_object().unwrap().clone();
                a.call("pick.answer".to_owned(), answer).await.unwrap();
            }
        };
        let (one, two, ()) = tokio::join!(
            a.call("comment.send".to_owned(), args.clone()),
            b.call("comment.send".to_owned(), args.clone()),
            answers
        );
        assert!(one.is_ok() != two.is_ok());
    });
    let got = home.run(&["capture", &agent.to_string()]).to_string();
    assert_eq!(got.matches("^[[201~").count(), 1, "{got}");
}

#[test]
fn sent_comments_take_no_room_and_a_broken_one_stops_nothing() {
    let mut editors = Editors::new(&neovims()[0]);
    fs::write(editors.home.path.join(FILE), TEXT).unwrap();
    let pane = editors.edit(FILE, &[]);
    add(&editors, &pane, &["V"], "Why?");
    editors.kill_server();
    let path = editors.home.folder().join("state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let projects = state["projects"].as_array_mut().unwrap();
    let all = projects
        .iter_mut()
        .find_map(|project| project["comments"].as_array_mut());
    let all = all.unwrap();
    let mut sent = all[0].clone();
    sent["state"] = json!("sent");
    all.push(json!({ "id": "broken" }));
    all.extend((0..100).map(|nth| {
        sent["id"] = json!(100_000 + nth);
        sent.clone()
    }));
    state["next_id"] = json!(200_000);
    fs::write(&path, state.to_string()).unwrap();
    editors.serve(env!("CARGO_BIN_EXE_kea"));
    assert_eq!(at(&editors).len(), 1);
    add(&editors, &pane, &["j"], "And this?");
    assert_eq!(at(&editors).len(), 2);
}
