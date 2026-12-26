//! Comments on lines of a file: they stay at their lines, whoever changes the file, and an agent gets them in one paste.

use std::fs;

use serde_json::Value;

use crate::editor::{Editors, SETUP, neovims, setup_folder};
use crate::eventually;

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
                editors.edit(FILE, &[]);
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
