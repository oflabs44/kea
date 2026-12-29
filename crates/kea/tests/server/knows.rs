//! What an agent learns from the language servers of an editor. The servers are in `servers.lua`.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::client::eventually;
use crate::editor::{Editors, rows, setup_folder};
use crate::turns::on_each;

pub fn editors(folder: &Path) -> Editors {
    let editors = Editors::new(folder);
    let setup = setup_folder(&editors.home);
    fs::remove_file(setup.join("init.vim")).unwrap();
    fs::write(setup.join("init.lua"), include_str!("servers.lua")).unwrap();
    editors
}

impl Editors {
    pub fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.home.path.join("shop").join(name);
        fs::write(&path, text).unwrap();
        path
    }

    /// The answer, and what is said beside it.
    #[track_caller]
    fn asks(&self, words: &[&str]) -> (Value, String) {
        let out = self.home.kea(&[words, &["--json"]].concat());
        assert!(out.status.success(), "{words:?}: {out:?}");
        let answer = serde_json::from_slice(&out.stdout).unwrap();
        (answer, String::from_utf8(out.stderr).unwrap())
    }

    #[track_caller]
    fn checks(&self, name: &str, more: &[&str]) -> (Value, String) {
        let file = format!("shop/{name}");
        let words = ["editor", "diagnostics", &self.first, "--file", &file];
        let (answer, said) = self.asks(&[&words, more].concat());
        (answer["diagnosis"].clone(), said)
    }

    fn until_asked(&self, pane: &str, what: &str) {
        eventually(what, || {
            let shown = self.home.kea(&["editor", "show", pane, "--json"]);
            String::from_utf8_lossy(&shown.stdout).contains(what)
        });
    }

    fn text(&self, name: &str) -> String {
        let file = format!("shop/{name}");
        let read = self.home.call(&["editor", "read", "--file", &file]);
        read["text"].as_str().unwrap().to_owned()
    }
}

/// The word with its reason, and how many are in the list.
fn said(diagnosis: &Value) -> (String, usize) {
    let why = diagnosis["why"].as_str().unwrap_or_default();
    let word = format!("{} {why}", diagnosis["word"].as_str().unwrap());
    let list = diagnosis["list"].as_array().unwrap();
    (word.trim_end().to_owned(), list.len())
}

fn is(word: &str, count: usize) -> (String, usize) {
    (word.to_owned(), count)
}

#[test]
fn an_agent_sees_an_error_repairs_the_file_and_hears_that_it_is_gone() {
    on_each(|folder| {
        let editors = editors(folder);
        let many: String = (1..=60).map(|n| format!("line {n}\n")).collect();
        for (name, word) in [
            ("a.pull", "fresh"),
            ("a.push", "settled"),
            ("a.both", "settled"),
        ] {
            let path = editors.file(name, &format!("ü漢 bad\nbad\n{many}"));
            let pane = editors.edit(&format!("shop/{name}"), &["--line", "40"]);
            editors.press(&pane, &["l", "l"]);
            let (found, _) = editors.checks(name, &[]);
            assert_eq!(said(&found), is(word, 2), "{name}: {found:#}");
            assert_eq!(
                found["list"][0],
                json!({
                    "file": path, "line": 1, "column": 4, "byte": 7,
                    "end": {"line": 1, "column": 7, "byte": 10},
                    "severity": "error", "text": "this is bad", "source": "test", "code": "B1",
                })
            );
            let view = || {
                let shown = editors.home.call(&["editor", "show", &pane]);
                [&shown["editor"]["cursor"], &shown["editor"]["in_view"]].map(Value::clone)
            };
            let before = view();

            fs::write(&path, format!("good\nbad\n{many}")).unwrap();
            let (found, _) = editors.checks(name, &[]);
            assert_eq!(said(&found), is(word, 1), "{name}: {found:#}");
            fs::write(&path, format!("good\ngood\n{many}")).unwrap();
            let (found, notices) = editors.checks(name, &[]);
            assert_eq!(said(&found), is(word, 0), "{name}: {found:#}");
            assert_eq!(notices, "");
            assert!(editors.text(name).starts_with("good\ngood\n"));
            assert_eq!(view(), before, "the person is where they were");
        }
        // The next Neovim starts its servers again.
        editors.home.call(&["editor", "restart"]);
        editors.file("a.pull", "bad\n");
        let (found, _) = editors.checks("a.pull", &[]);
        assert_eq!(said(&found), is("fresh", 1), "{found:#}");
        editors.file("a.pull", "good\n");
        editors.checks("a.pull", &[]);
        // As a person reads it, and an agent without `--json`.
        let words = ["editor", "diagnostics", &editors.first];
        let out = editors.home.kea(&words);
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.starts_with("settled: "), "{text}");
        assert!(text.contains("a.pull: fresh (pull fresh)"), "{text}");
    });
}

#[test]
fn the_empty_list_of_a_file_that_closed_is_no_answer() {
    on_each(|folder| {
        let editors = editors(folder);
        let path = editors.file("a.thrifty", "bad\n");
        editors.edit("shop/a.thrifty", &[]);
        for (text, word, count) in [
            ("bad\n", "settled", 1),
            ("good\n", "settled", 0),
            ("bad\nbad\n", "settled", 2),
            ("good\n", "settled", 0),
            // It says nothing of this one, and nobody can know why.
            ("still good\n", "not_known silent", 0),
        ] {
            fs::write(&path, text).unwrap();
            let (found, _) = editors.checks("a.thrifty", &["--timeout", "3"]);
            assert_eq!(said(&found), is(word, count), "{text:?}");
        }
    });
}

#[test]
fn a_server_with_a_command_is_asked_and_its_first_part_is_not_all() {
    on_each(|folder| {
        let editors = editors(folder);
        let path = editors.file("a.asked", "good\n");
        editors.edit("shop/a.asked", &[]);
        for (text, count) in [
            // It sends nothing of this one, because nothing changed.
            ("still good\n", 0),
            // It sends one, and the other one long after that.
            ("ü漢 bad\nbad\n", 2),
            ("good\n", 0),
        ] {
            fs::write(&path, text).unwrap();
            let begun = Instant::now();
            let (found, _) = editors.checks("a.asked", &[]);
            assert_eq!(said(&found), is("fresh", count), "{text:?}");
            assert!(begun.elapsed() < Duration::from_secs(5), "{text:?}");
        }
    });
}

#[test]
fn a_change_makes_the_lists_of_other_files_old() {
    on_each(|folder| {
        let editors = editors(folder);
        let path = editors.file("lib.linked", "good\n");
        editors.file("use.linked", "good\n");
        editors.edit("shop/lib.linked", &[]);
        editors.edit("shop/use.linked", &[]);
        assert_eq!(said(&editors.checks("use.linked", &[]).0), is("settled", 0));
        for (text, count) in [("breaks\n", 1), ("good\n", 0)] {
            fs::write(&path, text).unwrap();
            let (found, _) = editors.checks("use.linked", &[]);
            assert_eq!(said(&found), is("settled", count), "{text:?}");
        }
    });
}

/// On Linux, Neovim tells a server nothing of them.
#[test]
fn a_server_hears_of_a_changed_file_that_no_editor_has_open() {
    on_each(|folder| {
        let editors = editors(folder);
        for kind in ["told", "globs"] {
            let open = format!("use.{kind}");
            let lib = format!("lib.{kind}");
            editors.file(&open, "good\n");
            let path = editors.file(&lib, "fine\n");
            editors.edit(&format!("shop/{open}"), &[]);
            let count = || said(&editors.checks(&open, &[]).0);
            assert_eq!(count(), is("settled", 0), "{kind}");

            editors.file(&lib, "breaks\n");
            let (found, _) = editors.checks(&lib, &[]);
            assert_eq!(said(&found).0, "not_known not_open");
            assert_eq!(count(), is("settled", 1), "{kind}");
            // From now on, a question about anything else is enough.
            editors.file(&lib, "fine again\n");
            assert_eq!(count(), is("settled", 0), "{kind}");
            fs::remove_file(&path).unwrap();
            assert_eq!(count(), is("settled", 1), "{kind}");
            editors.file(&lib, "fine\n");
            assert_eq!(count(), is("settled", 0), "{kind}");
        }
        // One that the server did not register for.
        editors.file("other.globs", "breaks\n");
        editors.checks("other.globs", &[]);
        let (found, _) = editors.checks("use.globs", &[]);
        assert_eq!(said(&found), is("settled", 0));
    });
}

#[test]
fn a_file_that_cannot_be_read_again_keeps_its_text_and_its_list() {
    on_each(|folder| {
        let editors = editors(folder);
        let path = editors.file("a.push", "bad\n");
        editors.edit("shop/a.push", &[]);
        assert_eq!(said(&editors.checks("a.push", &[]).0), is("settled", 1));
        // Closed before it changes: Neovim also reads a changed file by itself.
        let mut open = fs::OpenOptions::new().write(true).open(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        open.write_all(b"good\n").unwrap();
        let (found, _) = editors.checks("a.push", &["--timeout", "3"]);
        assert_eq!(said(&found), is("settled", 1), "{found:#}");
        assert_eq!(found["files"][0]["disk"], "newer");
        assert_eq!(editors.text("a.push"), "bad");
    });
}

#[test]
fn a_file_that_changed_is_one_change_for_a_server_however_it_is_read_again() {
    on_each(|folder| {
        let editors = editors(folder);
        let path = editors.file("a.push", "good\n");
        let pane = editors.edit("shop/a.push", &[]);
        let hears = |what: &str| {
            let mut heard = String::new();
            eventually(what, || {
                heard = editors.lua(&pane, "_G.heard");
                heard == what
            });
            // Nothing more comes.
            thread::sleep(Duration::from_millis(500));
            assert_eq!(editors.lua(&pane, "_G.heard"), what);
        };
        hears("Open");
        // Nobody asks, and Neovim reads it by itself.
        fs::write(&path, "bad\n").unwrap();
        hears("Open Change Save");
        // An agent asks at the same time.
        fs::write(&path, "bad\nbad\n").unwrap();
        assert_eq!(said(&editors.checks("a.push", &[]).0), is("settled", 2));
        hears("Open Change Save Change Save");
        // The person takes the new file in the place of their own text.
        editors.press(&pane, &["i", "x", "escape"]);
        fs::write(&path, "good\n").unwrap();
        editors.until_asked(&pane, "Take the new file");
        editors.answer(&pane, "take the new file");
        hears("Open Change Save Change Save Change Change Save");
        assert_eq!(said(&editors.checks("a.push", &[]).0), is("settled", 0));
    });
}

#[test]
fn an_empty_list_is_never_good_without_an_answer_for_this_text() {
    on_each(|folder| {
        let editors = editors(folder);
        for name in ["a.late", "a.mute", "a.ends", "a.txt"] {
            editors.file(name, "bad\n");
            editors.edit(&format!("shop/{name}"), &[]);
        }
        // It still works on the first text, and then on the next one.
        let (found, _) = editors.checks("a.late", &["--timeout", "0.3"]);
        // On a busy computer, the first list can be there already.
        assert_eq!(said(&found).0, "not_known working");
        let (found, _) = editors.checks("a.late", &[]);
        assert_eq!(said(&found), is("settled", 1));
        editors.file("a.late", "good, and not bad, bad\n");
        let (found, _) = editors.checks("a.late", &["--timeout", "0.3"]);
        assert_eq!(said(&found).0, "not_known working");
        let (found, _) = editors.checks("a.late", &[]);
        assert_eq!(said(&found), is("settled", 2));

        let begun = Instant::now();
        let (found, _) = editors.checks("a.mute", &["--timeout", "1"]);
        assert_eq!(said(&found), is("not_known silent", 0));
        assert!((1.0..3.0).contains(&begun.elapsed().as_secs_f64()));

        assert_eq!(said(&editors.checks("a.ends", &[]).0), is("settled", 1));
        editors.file("a.ends", "good\n");
        // Its end comes while this waits.
        let (found, _) = editors.checks("a.ends", &[]);
        assert_eq!(said(&found), is("not_known ended", 0));

        assert_eq!(
            said(&editors.checks("a.txt", &[]).0),
            is("not_known no_server", 0)
        );
        editors.file("closed.pull", "bad\n");
        let (found, notices) = editors.checks("closed.pull", &[]);
        assert_eq!(said(&found), is("not_known not_open", 0));
        assert!(notices.contains("kea edit"), "{notices}");
        for (name, what) in [("none.pull", "no such file"), ("", "a folder")] {
            let file = format!("shop/{name}");
            for command in [
                &["editor", "diagnostics", &editors.first, "--file", &file][..],
                &["editor", "read", "--file", &file],
                &["editor", "symbols", &file],
            ] {
                let (_, reason, why) = editors.home.fails(command);
                assert_eq!(reason, "no_editor");
                assert!(why.contains(what) && !why.contains("disk"), "{why}");
            }
        }
    });
}

#[test]
fn text_that_is_not_saved_stays_and_the_newer_file_is_named() {
    on_each(|folder| {
        let editors = editors(folder);
        let path = editors.file("a.pull", "bad\n");
        let pane = editors.edit("shop/a.pull", &[]);
        editors.press(&pane, &["o", "b", "a", "d", "escape"]);
        fs::write(&path, "good\n").unwrap();
        // In the middle of a command, this Neovim does not answer.
        editors.press(&pane, &["g"]);
        let file = ["--file", "shop/a.pull", "--timeout", "0"];
        let words = [&["editor", "diagnostics", &editors.first], &file[..]].concat();
        assert_eq!(editors.home.fails(&words).1, "no_answer");
        // Of a project, the answer has what the others know, and says that this one is missing.
        let words = ["editor", "diagnostics", &editors.first, "--timeout", "0"];
        let (found, notices) = editors.asks(&words);
        assert_eq!(said(&found["diagnosis"]), is("not_known busy", 0));
        assert!(notices.contains("an editor did not answer"), "{notices}");
        editors.press(&pane, &["escape"]);
        // The person has to say what becomes of both, and an agent has its answer meanwhile.
        editors.until_asked(&pane, "Take the new file");
        for is_open in [true, false] {
            let (found, notices) = editors.checks("a.pull", &[]);
            assert_eq!(said(&found), is("fresh", 2));
            let file = &found["files"][0];
            assert_eq!(
                (&file["unsaved"], &file["disk"]),
                (&json!(true), &json!("newer"))
            );
            assert!(notices.contains("newer on the disk"), "{notices}");
            if is_open {
                editors.answer(&pane, "keep mine");
            }
        }
        assert_eq!(editors.text("a.pull"), "bad\nbad");
        // Nothing asks the person again.
        assert!(rows(&editors.home.call(&["capture", &pane]))[1].contains("bad"));
        // They take it back, and the next question reads the file.
        editors.press(&pane, &["u"]);
        let (found, notices) = editors.checks("a.pull", &[]);
        assert_eq!((said(&found), notices.as_str()), (is("fresh", 0), ""));
        assert_eq!(editors.text("a.pull"), "good");
        fs::remove_file(&path).unwrap();
        assert_eq!(editors.checks("a.pull", &[]).0["files"][0]["disk"], "gone");
    });
}

#[test]
fn a_wait_holds_up_nobody_and_its_answer_is_for_the_last_text() {
    on_each(|folder| {
        let editors = editors(folder);
        editors.file("a.held", "bad\n");
        let pane = editors.edit("shop/a.held", &[]);
        thread::scope(|all| {
            let waits = all.spawn(|| editors.checks("a.held", &["--timeout", "60s"]).0);
            thread::sleep(Duration::from_millis(500));
            for _ in 0..3 {
                editors.press(&pane, &["o", "b", "a", "d", "escape"]);
                editors.home.call(&["editor", "show", &pane]);
                thread::sleep(Duration::from_millis(300));
            }
            // All of that was done before the server says anything, so nothing of it waited for the answer.
            assert!(!waits.is_finished());
            fs::write(editors.home.path.join("go"), "").unwrap();
            assert_eq!(said(&waits.join().unwrap()), is("settled", 4));
        });
    });
}

#[test]
fn a_project_has_the_files_of_all_its_folders_and_no_other() {
    on_each(|folder| {
        let editors = editors(folder);
        for name in ["one", "two", "other"] {
            let at = editors.home.path.join(name);
            fs::create_dir(&at).unwrap();
            fs::write(at.join("a.pull"), "bad\nbad\n").unwrap();
        }
        editors
            .home
            .call(&["project", "new", "--local", "both", "--folder", "one"]);
        editors.home.call(&["folder", "add", "both", "two"]);
        let tab = editors.home.call(&["tab", "new", "both"]);
        let pane = tab["pane"].to_string();
        for file in ["one/a.pull", "two/a.pull"] {
            editors.home.call(&["edit", &pane, file]);
        }
        editors.file("a.pull", "bad\n");
        editors.edit("shop/a.pull", &[]);
        let all = |more: &[&str]| {
            let words = ["editor", "diagnostics", &pane];
            let (answer, said) = editors.asks(&[&words, more].concat());
            (answer["diagnosis"].clone(), said)
        };
        let (found, _) = all(&[]);
        assert_eq!(said(&found), is("fresh", 4), "{found:#}");
        assert_eq!(found["files"].as_array().unwrap().len(), 2);
        let (found, notices) = all(&["--limit", "3"]);
        assert_eq!((said(&found), &found["total"]), (is("fresh", 3), &json!(4)));
        assert!(
            found["cut"] == true && notices.contains("cut here"),
            "{notices}"
        );
    });
}

#[test]
fn places_come_from_the_servers_and_a_missing_answer_is_no_empty_list() {
    on_each(|folder| {
        let editors = editors(folder);
        let path = editors.file("a.pull", "ü漢 bad\n  bad bad\n");
        editors.edit("shop/a.pull", &[]);
        let asks = |words: &[&str]| {
            let (answer, said) = editors.asks(&[&["editor"], words].concat());
            (answer["places"].clone(), said)
        };
        let (found, _) = asks(&["definition", "shop/a.pull", "2", "4"]);
        assert_eq!(
            found["list"],
            json!([{
                "file": path, "line": 1, "column": 4, "byte": 7,
                "end": {"line": 1, "column": 7, "byte": 10}, "text": "ü漢 bad",
            }])
        );
        let (found, notices) = asks(&["references", "shop/a.pull", "2", "4", "--limit", "2"]);
        assert_eq!((&found["total"], &found["cut"]), (&json!(3), &json!(true)));
        assert_eq!(found["list"][1]["text"], "bad bad");
        assert!(notices.contains("cut here: 2 of 3"), "{notices}");
        let (found, _) = asks(&["symbols", "shop/a.pull"]);
        assert_eq!(
            found["list"][1]["symbol"],
            json!({"name": "inner", "kind": "Function", "within": "Outer"})
        );
        // The file on the disk is read again for these too.
        fs::write(&path, "bad\n").unwrap();
        assert_eq!(asks(&["references", "shop/a.pull", "1", "1"]).0["total"], 1);

        editors.file("a.push", "bad\n");
        editors.edit("shop/a.push", &[]);
        eventually("it starts, and cannot do it", || {
            let (_, reason, why) = editors.home.fails(&["editor", "symbols", "shop/a.push"]);
            reason == "no_answer" && why.contains("push cannot do this")
        });
        let (_, _, why) = (editors.home).fails(&["editor", "definition", "shop/a.pull", "9", "1"]);
        assert!(why.contains("has only 1 lines"), "{why}");
    });
}

#[test]
fn a_file_that_is_read_again_leaves_the_person_where_they_are() {
    on_each(|folder| {
        let editors = editors(folder);
        let lines = |first: &str| -> String {
            let rest = (2..=100).map(|n| format!("line {n}\n"));
            std::iter::once(format!("{first}\n")).chain(rest).collect()
        };
        let path = editors.file("a.pull", &lines("bad"));
        // One in Insert mode, and then the keys go to another pane with the same file.
        let one = editors.edit("shop/a.pull", &["--line", "70"]);
        // Not after a letter: the menu that opens there marks the text as changed.
        editors.press(&one, &["i"]);
        let two = editors.edit("shop/a.pull", &["--line", "30"]);
        editors.press(&two, &["z", "t", "V", "j"]);
        let view = |pane: &str| {
            let shown = editors.home.call(&["editor", "show", pane])["editor"].clone();
            ["cursor", "in_view", "mode", "selection"].map(|name| shown[name].clone())
        };
        let before = [view(&one), view(&two)];
        fs::write(&path, lines("good")).unwrap();
        assert_eq!(said(&editors.checks("a.pull", &[]).0), is("fresh", 0));
        assert_eq!([view(&one), view(&two)], before);
        // Whoever writes a file empties it first, and Neovim can read it before all is there.
        editors.press(&two, &["escape"]);
        let before = [view(&one), view(&two)];
        let all = lines("good");
        let half = &all[..all.find("line 20").unwrap()];
        for part in ["", half, &all] {
            fs::write(&path, part).unwrap();
            eventually("it is read", || {
                // Neovim can be busy, and then there is no text.
                let read = ["editor", "read", "--file", "shop/a.pull", "--json"];
                let read = editors.home.kea(&read).stdout;
                serde_json::from_slice::<Value>(&read)
                    .is_ok_and(|read| read["text"] == part.trim_end())
            });
        }
        assert_eq!([view(&one), view(&two)], before);
        editors.press(&one, &["X"]);
        assert!(editors.text("a.pull").contains("\nXline 70\n"));
    });
}

#[test]
fn a_language_server_that_does_not_start_says_why_once() {
    on_each(|folder| {
        let editors = editors(folder);
        for name in ["one.broken", "two.broken"] {
            editors.file(name, "a\n");
        }
        let pane = editors.edit("shop/one.broken", &[]);
        let setup = editors.file(
            "broken.lua",
            r#"Told = {}
            local tells = kea_editor.note
            kea_editor.note = function(says)
              table.insert(Told, says.title .. ': ' .. says.details)
              return tells(says)
            end
            vim.filetype.add({ extension = { broken = 'broken' } })
            vim.lsp.config('broken', { filetypes = { 'broken' }, cmd = { 'sh', '-c',
              'echo "No \\"version\\" is set" >&2; echo more >&2; exit 1' } })
            vim.lsp.enable('broken')
            return 1"#,
        );
        editors.lua(&pane, &format!("dofile('{}')", setup.display()));
        editors.lua(&pane, "vim.cmd('edit') or 1");
        eventually("what is wrong", || editors.lua(&pane, "#Told") == "1");
        editors.lua(&pane, "vim.cmd('edit two.broken') or 1");
        thread::sleep(Duration::from_millis(700));
        let says = editors.lua(&pane, "table.concat(Told, '|')");
        assert!(
            says.contains("The Broken helper does not start: No \"version\" is set")
                && !says.contains('|')
                && !says.contains("more"),
            "{says}"
        );
    });
}
