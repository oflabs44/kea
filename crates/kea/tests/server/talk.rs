//! What an editor says and asks: a window gets it as data, and Neovim never waits for "Press ENTER".

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use kea_client::{Connection, Draws};
use kea_nvim::input::Input as Typed;
use kea_nvim::screen::Screen;
use kea_nvim::talk::{Answer, Level, Offer, Question};
use serde_json::json;
use tokio::time::sleep;

use crate::client::eventually;
use crate::editor::{Editors, setup_folder};
use crate::notify::{list, words};
use crate::pictures::{Window, room};
use crate::streams::{block_on, open};
use crate::turns::on_each;

const INIT: &str = "
vim.keymap.set('n', 'X', function()
  Said = vim.fn.confirm('Sure?', '&Yes\\n&No')
end)
";

fn editors(folder: &Path) -> Editors {
    let editors = Editors::new(folder);
    let setup = setup_folder(&editors.home);
    fs::remove_file(setup.join("init.vim")).unwrap();
    fs::write(setup.join("init.lua"), INIT).unwrap();
    editors
}

pub async fn window(connection: &Connection, pane: &str) -> Window {
    let draws = vec![Draws::CommandLine, Draws::Messages];
    let own = Some(room((60, 12), (100, 30)));
    let mut window = Window::drawing(connection, pane, own, draws).await;
    window.press(&[]).await;
    sees(&mut window, "the keys", |screen| screen.pane().is_current).await;
    window
}

pub async fn sees(window: &mut Window, what: &str, so: impl Fn(&Screen) -> bool) {
    if !so(window.screen()) {
        window.until(what, so).await;
    }
}

fn last(screen: &Screen) -> Option<(Level, &str, u64)> {
    let last = screen.notes().0.last()?;
    Some((last.level, &last.says.title, last.times))
}

async fn asks(window: &mut Window, says: &str) -> Question {
    sees(window, says, |screen| {
        screen.question().is_some_and(|open| open.says == says)
    })
    .await;
    window.screen().question().unwrap()
}

fn labels(question: &Question) -> Vec<&str> {
    let Answer::Choice { choices, .. } = &question.answer else {
        panic!("no choices: {question:?}");
    };
    choices.iter().map(|one| &one.label[..]).collect()
}

async fn answer(window: &mut Window, question: &Question, choice: Option<usize>) {
    let answer = Typed::Answer {
        question: question.number,
        choice,
    };
    window.input.send_whole(answer.encode()).await;
    let before = question.number;
    sees(window, "the end of the question", |screen| {
        screen.question().is_none_or(|open| open.number != before)
    })
    .await;
}

fn text(screen: &Screen) -> Vec<String> {
    let grid = screen.pane().grid.and_then(|own| screen.grid(own));
    let rows = grid.map(|grid| grid.text()).unwrap_or_default();
    rows.iter().map(|row| row.trim().to_owned()).collect()
}

fn first_row(screen: &Screen) -> String {
    text(screen).into_iter().next().unwrap_or_default()
}

#[test]
fn a_message_is_a_note_and_what_one_sees_anyway_says_nothing() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        let other = editors.edit("shop/b.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window
                .press(&["3", "y", "y", "d", "d", "u", "3", "x"])
                .await;
            window.press(&["escape", "v", "escape"]).await;
            window.command("w").await;
            window.command("set number").await;
            window.settle().await;
            assert!(
                window.screen().notes().0.is_empty(),
                "{:?}",
                last(window.screen())
            );

            window.command("echo 'one'").await;
            sees(&mut window, "a note", |s| {
                last(s) == Some((Level::Info, "one", 1))
            })
            .await;
            // A plugin can give the title.
            window
                .command("lua vim.notify('Done', nil, { title = 'lazy' })")
                .await;
            sees(&mut window, "a title", |s| {
                let last = s.notes().0.last();
                last.is_some_and(|note| note.says.whole() == "lazy\nDone")
            })
            .await;
            window.command("nothing").await;
            let error = (Level::Error, "Not an editor command: nothing", 1);
            sees(&mut window, "an error", |s| last(s) == Some(error)).await;
            window
                .command("lua vim.notify('slow', vim.log.levels.WARN)")
                .await;
            sees(&mut window, "a warning", |s| {
                last(s) == Some((Level::Warning, "slow", 1))
            })
            .await;

            // Without end: a client gets few events, and the last one is right.
            window
                .command("lua vim.schedule(function() for i = 1, 3000 do vim.notify('n' .. (i < 2000 and i or 0)) end end)")
                .await;
            let mut news = 0;
            while last(window.screen()) != Some((Level::Info, "n0", 1001)) {
                window.next().await;
                news += 1;
            }
            assert!(news < 40, "{news} events");

            // They belong to the pane that had the keys, and a new window gets them too.
            let mut right = super::talk::window(&connection, &other).await;
            right.command("echo 'right'").await;
            sees(&mut right, "its own", |s| {
                last(s) == Some((Level::Info, "right", 1))
            })
            .await;
            assert_eq!(right.screen().notes().0.len(), 1);
            window.settle().await;
            assert_eq!(last(window.screen()), Some((Level::Info, "n0", 1001)));

            // The footer.
            right.press(&["2", "d"]).await;
            sees(&mut right, "the keys", |s| s.foot().keys == "2d").await;
            right.press(&["escape"]).await;
            sees(&mut right, "no keys", |s| s.foot().keys.is_empty()).await;
        });
    });
}

#[test]
fn several_lines_are_a_list_that_closes_with_one_key() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            for (command, first) in [
                ("lua print('a\\nb\\nc')", "a"),
                ("!printf 'x\\ny\\nz\\n'", "x"),
                ("echo 'p' | echo 'q'", "p"),
            ] {
                window.command(command).await;
                sees(&mut window, command, |s| first_row(s) == first).await;
                // Neovim's own keys work in it.
                window.press(&["j", "q"]).await;
                sees(&mut window, "the file", |s| {
                    first_row(s).ends_with("line 1")
                })
                .await;
            }
            window.command("nosuch").await;
            sees(&mut window, "an error", |s| !s.notes().0.is_empty()).await;
            window.command("messages").await;
            // The list has the notes, so the corner has them no more.
            sees(&mut window, "the last messages", |s| {
                text(s).iter().any(|row| row == "c") && s.notes().0.is_empty()
            })
            .await;
            window.press(&["escape"]).await;
            sees(&mut window, "the file", |s| {
                first_row(s).ends_with("line 1")
            })
            .await;
            window.input.send_whole(Typed::Messages.encode()).await;
            sees(&mut window, "the same by the panel", |s| {
                text(s).iter().any(|row| row == "c")
            })
            .await;
            window.press(&["q"]).await;
            assert!(
                editors.home.call(&["editor", "messages", &pane])["text"]
                    .as_str()
                    .unwrap()
                    .contains('c')
            );
        });
    });
}

#[test]
fn a_question_takes_only_an_answer_to_what_somebody_saw() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            // Typed ahead, and held: nothing of it chooses.
            window.press(&["X", "y", "enter", "escape", "n"]).await;
            let open = asks(&mut window, "Sure?").await;
            assert_eq!(labels(&open), ["Yes", "No"]);
            window.press(&["y", "y", "y"]).await;
            window.settle().await;
            assert_eq!(window.screen().question(), Some(open.clone()));

            // An agent and a person without a window see it too, and one can answer.
            let shown = editors.home.call(&["editor", "show", &pane]);
            let asked = json!({ "number": open.number, "text": "Sure?", "choices": ["Yes", "No"] });
            assert_eq!(shown["editor"]["question"], asked);
            let out = editors.home.kea(&["capture", &pane, "--json"]);
            let captured: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(captured["question"], asked);
            let (_, reason, why) =
                editors
                    .home
                    .fails(&["editor", "answer", &pane, &open.number.to_string(), "maybe"]);
            assert_eq!(
                (&reason[..], why.contains("Yes | No")),
                ("invalid_params", true)
            );
            let old = (open.number + 1).to_string();
            (editors.home).fails(&["editor", "answer", &pane, &old, "yes"]);
            editors.answer(&pane, "no");
            sees(&mut window, "no question", |s| s.question().is_none()).await;
            assert_eq!(editors.lua(&pane, "Said"), "2");

            window.press(&["X"]).await;
            let open = asks(&mut window, "Sure?").await;
            answer(&mut window, &open, Some(0)).await;
            assert_eq!(editors.lua(&pane, "Said"), "1");
            window.press(&["X"]).await;
            let open = asks(&mut window, "Sure?").await;
            answer(&mut window, &open, None).await;
            assert_eq!(editors.lua(&pane, "Said"), "0");

            // A letter that is no answer changes nothing, also when a person or an agent presses it often.
            window
                .command("lua Said = vim.fn.confirm('Which\\none?', '&Keep\\n&Take\\n&Compare', 1)")
                .await;
            let open = asks(&mut window, "Which\none?").await;
            sleep(Duration::from_millis(500)).await;
            window.press(&["j", "x", "down", "j"]).await;
            let _ = (editors.home).kea(&["pane", "press", &pane, "j"]);
            window.settle().await;
            assert_eq!(window.screen().question(), Some(open.clone()));
            answer(&mut window, &open, Some(1)).await;
            assert_eq!(editors.lua(&pane, "Said"), "2");

            // A list of rows, and a text.
            window
                .command("lua Said = vim.fn.inputlist({'Which one?', '1. red', '2. blue'})")
                .await;
            let open = asks(&mut window, "Which one?").await;
            assert_eq!(labels(&open), ["red", "blue"]);
            answer(&mut window, &open, Some(1)).await;
            assert_eq!(editors.lua(&pane, "Said"), "2");
            window
                .command("lua Said = vim.fn.input('Name: ', 'a b')")
                .await;
            let open = asks(&mut window, "Name").await;
            let Answer::Text {
                text,
                at,
                is_secret,
            } = &open.answer
            else {
                panic!("{open:?}");
            };
            assert_eq!((&text[..], *at, *is_secret), ("a b", 3, false));
            sleep(Duration::from_millis(400)).await;
            window.press(&["c", "enter"]).await;
            sees(&mut window, "no question", |s| s.question().is_none()).await;
            assert_eq!(editors.lua(&pane, "Said"), "a bc");
            window.command("lua Said = vim.fn.input('Name: ')").await;
            asks(&mut window, "Name").await;
            editors.answer(&pane, "two <words>");
            sees(&mut window, "no question", |s| s.question().is_none()).await;
            assert_eq!(editors.lua(&pane, "Said"), "two <words>");
            // No character of an answer is a key: neither Enter, nor what would then stand behind it.
            window.command("lua Said = vim.fn.input('Name: ')").await;
            asks(&mut window, "Name").await;
            editors.answer(&pane, "one\r:let g:ran = 1\rtwo\tthree\u{1b}\u{9b}x");
            sees(&mut window, "no question", |s| s.question().is_none()).await;
            let whole = "one :let g:ran = 1 two three  x";
            assert_eq!(editors.lua(&pane, "Said"), whole);
            assert_eq!(editors.lua(&pane, "vim.g.ran == nil"), "true");

            // An answer to a question that was open for long lets nothing through to the next one.
            window
                .command("lua Said = vim.fn.inputlist({'Which one?', '1. red', '2. blue'})")
                .await;
            let open = asks(&mut window, "Which one?").await;
            sleep(Duration::from_millis(500)).await;
            answer(&mut window, &open, Some(1)).await;
            window.press(&["X", "y"]).await;
            let open = asks(&mut window, "Sure?").await;
            window.settle().await;
            assert_eq!(window.screen().question(), Some(open.clone()));
            answer(&mut window, &open, None).await;

            // Neovim takes `d` for the first one only, and Enter for the usual one.
            for (usual, labels_are) in [
                (2, &["Delete", "Discard", "Keep"][..]),
                (3, &["Delete", "Keep"]),
            ] {
                let ask = format!(
                    "lua Said = vim.fn.confirm('What?', 'Delete\\nDiscard\\nKeep', {usual})"
                );
                window.command(&ask).await;
                let open = asks(&mut window, "What?").await;
                assert_eq!(labels(&open), labels_are);
                answer(&mut window, &open, Some(1)).await;
                assert_eq!(editors.lua(&pane, "Said"), usual.to_string());
            }
        });
    });
}

#[test]
fn a_secret_is_in_nothing_that_the_server_gives() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            window
                .command("lua Said = #vim.fn.inputsecret('Key: ')")
                .await;
            asks(&mut window, "Key").await;
            window.press(&["h", "u", "n", "t"]).await;
            sees(&mut window, "four letters", |s| {
                s.question().is_some_and(|open| {
                    matches!(
                        open.answer,
                        Answer::Text {
                            at: 4,
                            is_secret: true,
                            ..
                        }
                    )
                })
            })
            .await;
            let out = editors.home.kea(&["capture", &pane, "--layers", "--json"]);
            let shown = editors.home.call(&["editor", "show", &pane]).to_string();
            let all = format!(
                "{}{shown}{:?}",
                String::from_utf8_lossy(&out.stdout),
                window.screen().question()
            );
            assert!(!all.contains("hunt"), "{all}");
            sleep(Duration::from_millis(400)).await;
            window.press(&["enter"]).await;
            sees(&mut window, "no question", |s| s.question().is_none()).await;
            assert_eq!(editors.lua(&pane, "Said"), "4");
        });
    });
}

#[test]
fn a_replace_asks_about_each_match() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            window.command("1,4s/line/row/c").await;
            let says = "Replace this with \u{201c}row\u{201d}?";
            for (choice, row) in [(Some(0), 0), (Some(1), 1), (Some(0), 2), (None, 3)] {
                let open = asks(&mut window, says).await;
                // The window keeps its question away from there.
                sees(&mut window, "the match", |s| s.match_row() == Some(row)).await;
                assert!(matches!(
                    open.answer,
                    Answer::Choice {
                        is_replace: true,
                        ..
                    }
                ));
                answer(&mut window, &open, choice).await;
            }
            sees(&mut window, "the end", |s| s.question().is_none()).await;
            assert_eq!(
                editors.lua(
                    &pane,
                    "table.concat(vim.api.nvim_buf_get_lines(0, 0, 4, true), ',')"
                ),
                "row 1,line 2,row 3,line 4"
            );

            // The file changes meanwhile. The command goes on with the text that it began with.
            window.command("w").await;
            window.command("%s/row/line/c").await;
            let open = asks(&mut window, "Replace this with \u{201c}line\u{201d}?").await;
            let file = editors.home.path.join("shop/a.txt");
            fs::write(&file, "agent\nrow\n").unwrap();
            sleep(Duration::from_millis(400)).await;
            answer(&mut window, &open, Some(0)).await;
            sees(&mut window, "the next match", |s| s.match_row() == Some(2)).await;
            let open = asks(&mut window, "Replace this with \u{201c}line\u{201d}?").await;
            answer(&mut window, &open, None).await;
            let open = asks(
                &mut window,
                "a.txt changed on the disk, and your text is not saved.",
            )
            .await;
            assert!(first_row(window.screen()).ends_with("line 1"));
            answer(&mut window, &open, Some(1)).await;
            sees(&mut window, "the new file", |s| {
                first_row(s).ends_with("agent")
            })
            .await;

            // Without a change of theirs, the new file comes when the question is answered.
            window.command("%s/row/line/c").await;
            let open = asks(&mut window, "Replace this with \u{201c}line\u{201d}?").await;
            fs::write(&file, "agent 2\n").unwrap();
            sleep(Duration::from_millis(400)).await;
            window.settle().await;
            assert!(first_row(window.screen()).ends_with("agent"));
            answer(&mut window, &open, None).await;
            sees(&mut window, "the new file", |s| {
                first_row(s).ends_with("agent 2")
            })
            .await;
        });
    });
}

#[test]
fn text_that_is_not_saved_and_a_new_file_on_the_disk_ask_once() {
    on_each(|folder| {
        let editors = editors(folder);
        let file = editors.home.path.join("shop/a.txt");
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            // Nothing is lost, so nothing is asked.
            fs::write(&file, "new\ntwo\n").unwrap();
            sees(&mut window, "the new text", |s| {
                first_row(s).ends_with("new")
            })
            .await;
            assert_eq!(window.screen().question(), None);

            let says = "a.txt changed on the disk, and your text is not saved.";
            // Taken before the file changes, or Neovim reads the new one first.
            window.does(&["i", "m", "i", "n", "e", "space"]).await;
            fs::write(&file, "agent\n").unwrap();
            // Not in the middle of a word.
            window.settle().await;
            sleep(Duration::from_millis(900)).await;
            window.settle().await;
            assert_eq!(window.screen().question(), None);
            window.press(&["escape"]).await;
            let open = asks(&mut window, says).await;
            assert_eq!(labels(&open), ["Keep mine", "Take the new file", "Compare"]);
            answer(&mut window, &open, Some(2)).await;
            sees(&mut window, "both texts", |s| {
                let text = text(s);
                text.iter().any(|row| row == "-agent") && text.iter().any(|row| row == "+mine new")
            })
            .await;
            window.press(&["q"]).await;
            let open = asks(&mut window, says).await;
            answer(&mut window, &open, Some(0)).await;
            // They said it once, so the write does not ask again.
            window.command("w").await;
            window.does(&[]).await;
            // The file has the text a moment before Neovim is done with it, and takes keys again.
            eventually("it is saved", || {
                editors.capture_waiting(&pane)["unsaved"] != true
            });
            assert_eq!(fs::read_to_string(&file).unwrap(), "mine new\ntwo\n");

            window.does(&["i", "x", "escape"]).await;
            fs::write(&file, "agent\n").unwrap();
            let open = asks(&mut window, says).await;
            answer(&mut window, &open, Some(1)).await;
            sees(&mut window, "the new file", |s| {
                first_row(s).ends_with("agent")
            })
            .await;
            window.press(&["u"]).await;
            sees(&mut window, "their text", |s| first_row(s).ends_with("new")).await;

            // They kept theirs over another file than the one that is there now.
            window.does(&["i", "y", "escape"]).await;
            fs::write(&file, "agent\n").unwrap();
            let open = asks(&mut window, says).await;
            answer(&mut window, &open, Some(0)).await;
            fs::write(&file, "nobody saw this\n").unwrap();
            window.command("w").await;
            let again = "The file changed on the disk after you opened it.";
            let open = asks(&mut window, again).await;
            assert_eq!(labels(&open), ["Write over it", "Leave the file as it is"]);
            answer(&mut window, &open, None).await;
            window.settle().await;
            assert_eq!(fs::read_to_string(&file).unwrap(), "nobody saw this\n");
            assert!(
                !window
                    .screen()
                    .notes()
                    .0
                    .iter()
                    .any(|note| note.says.title.contains("WARNING"))
            );
            if window.screen().question().is_some() {
                let open = asks(&mut window, says).await;
                answer(&mut window, &open, Some(0)).await;
            }

            // The end of the pane asks in the same way, and Esc loses nothing.
            window.command("q").await;
            let says = "Save a.txt before it closes?";
            let open = asks(&mut window, says).await;
            assert_eq!(
                labels(&open),
                ["Save and close", "Close without saving", "Keep it open"]
            );
            answer(&mut window, &open, None).await;
            window.settle().await;
            assert!(first_row(window.screen()).contains("mine"));
        });
    });
}

#[test]
fn text_that_a_lost_editor_left_comes_back() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        editors.press(&pane, &["i", "l", "o", "s", "t", "space", "escape"]);
        editors.type_text(&pane, ":preserve | lua vim.uv.kill(vim.fn.getpid(), 9)");
        editors.press(&pane, &["enter"]);
        eventually("the server knows it", || {
            let out = editors.home.kea(&["capture", &pane, "--json"]);
            String::from_utf8_lossy(&out.stderr).contains("swap file")
        });
        let pane = editors.edit("shop/b.txt", &[]);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            window.command("edit a.txt").await;
            let says = "An editor ended before it saved a.txt. Its text is still there.";
            let open = asks(&mut window, says).await;
            assert_eq!(
                labels(&open),
                ["Bring that text back", "Open the file as it is"]
            );
            answer(&mut window, &open, Some(0)).await;
            sees(&mut window, "the text", |s| {
                first_row(s).ends_with("lost line 1")
            })
            .await;
            // After a save, nobody asks again.
            window.command("w").await;
            window.command("bwipe").await;
            window.settle().await;
            eventually("the end of the old copy", || {
                let swaps = fs::read_dir(swap_folder(&editors)).unwrap();
                let mut names = swaps.map(|one| one.unwrap().file_name());
                !names.any(|name| name.to_string_lossy().contains("a.txt"))
            });
            window.command("edit a.txt").await;
            window.settle().await;
            assert_eq!(window.screen().question(), None);
            let row = first_row(window.screen());
            assert!(
                row.ends_with("lost line 1"),
                "{row} {:?}",
                window.screen().notes()
            );
        });
    });
}

/// Where the Neovim of Kea has its swap files.
fn swap_folder(editors: &Editors) -> PathBuf {
    let state = fs::read_dir(editors.home.path.join("state")).unwrap();
    let mut folders = state.map(|one| one.unwrap().path().join("nvim/swap"));
    folders.find(|one| one.exists()).unwrap()
}

/// Each text can come back, whatever the name of its file is.
#[test]
fn of_two_lost_editors_each_text_comes_back_and_no_name_runs_a_command() {
    on_each(|folder| {
        let editors = editors(folder);
        let name = "[a] `touch ran`.txt";
        let file = editors.home.path.join("shop").join(name);
        fs::write(&file, "disk\n").unwrap();
        let pane = editors.edit("shop/b.txt", &[]);
        for says in ["first", "second"] {
            let dies = "lua vim.uv.kill(vim.fn.getpid(), 9)";
            let mut other = lost_neovim(&editors, folder, &file, says, dies);
            other.wait().unwrap();
        }
        let copies = || {
            let swaps = fs::read_dir(swap_folder(&editors)).unwrap();
            let names = swaps.map(|one| one.unwrap().file_name().into_string().unwrap());
            names
                .filter(|one| one.contains("touch"))
                .collect::<Vec<_>>()
        };
        assert_eq!(copies().len(), 2);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            let says =
                format!("2 editors ended before they saved {name}. Their texts are still there.");
            // Whichever one takes, the other one can still come back.
            for (choice, text) in [(0, "first"), (1, "second")] {
                let picked = ["edit", &pane, file.to_str().unwrap(), "--reuse"];
                assert_eq!(editors.home.call(&picked)["pane"].to_string(), pane);
                let open = asks(&mut window, &says).await;
                assert_eq!(labels(&open).len(), 3);
                answer(&mut window, &open, Some(choice)).await;
                sees(&mut window, text, |s| first_row(s).ends_with(text)).await;
                window.command("w").await;
                window.command("enew").await;
                window.command("bwipe #").await;
                window.does(&[]).await;
                eventually("the text is saved", || {
                    fs::read_to_string(&file).is_ok_and(|now| now == format!("{text}\n"))
                });
                // This editor's own one goes with `bwipe`, and both old ones stay.
                eventually("two copies", || copies().len() == 2);
            }
        });
        let ran = |one: &PathBuf| one.join("ran").exists();
        let home = editors.home.path.clone();
        assert!(![home.join("shop"), home].iter().any(ran));
    });
}

/// The question comes right after the file, and Neovim says both at once when it was slow. So the file is open, and
/// nobody hears that Neovim waits for a key.
#[test]
fn a_file_that_opens_slowly_and_then_asks_is_open() {
    on_each(|folder| {
        let editors = editors(folder);
        let slow = "vim.api.nvim_create_autocmd('BufReadPost', { callback = function() vim.uv.sleep(300) end })";
        let init = setup_folder(&editors.home).join("init.lua");
        fs::write(init, slow).unwrap();
        let pane = editors.edit("shop/b.txt", &[]);
        let mut other = other_neovim(&editors, folder, "lua vim.uv.kill(vim.fn.getpid(), 9)");
        other.wait().unwrap();
        let file = editors.home.path.join("shop/a.txt");
        let opened = (editors.home).call(&["edit", &pane, file.to_str().unwrap(), "--reuse"]);
        assert_eq!(opened["pane"].to_string(), pane);
        eventually("it asks", || {
            let shown = editors.home.call(&["editor", "show", &pane]);
            shown["editor"]["question"]
                .to_string()
                .contains("An editor ended")
        });
    });
}

/// Another Neovim with a.txt, and with `script` run in it, that has its swap file where Kea has them.
fn other_neovim(editors: &Editors, folder: &Path, script: &str) -> Child {
    let file = editors.home.path.join("shop/a.txt");
    lost_neovim(editors, folder, &file, "lost", script)
}

/// The same with this file, and with a text in it that it does not save.
fn lost_neovim(editors: &Editors, folder: &Path, file: &Path, text: &str, script: &str) -> Child {
    let folder_is = format!("set directory={}//", swap_folder(editors).display());
    let changes = format!("call setline(1, '{text}') | preserve");
    Command::new(folder.join("nvim"))
        .args(["--clean", "--headless", "--cmd", &folder_is])
        .args(["--cmd", "autocmd SwapExists * let v:swapchoice = 'e'"])
        .args(["-c", &changes, "-c", script])
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn a_file_that_another_neovim_has_opens_with_a_question_and_a_killed_one_has_nothing() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/b.txt", &[]);
        let ready = editors.home.path.join("ready");
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            let says_ready = format!("call writefile([], '{}')", ready.display());
            let mut other = other_neovim(&editors, folder, &says_ready);
            eventually("the other Neovim", || ready.exists());
            window.command("edit a.txt").await;
            let says = format!(
                "a.txt is open in another editor too (process {}).",
                other.id()
            );
            let open = asks(&mut window, &says).await;
            answer(&mut window, &open, None).await;
            window.settle().await;
            window.command("edit b.txt").await;
            sees(&mut window, "b.txt", |s| first_row(s).ends_with("other")).await;
            window.command("bwipe a.txt").await;
            window.settle().await;

            // Its parent, which is this test, does not collect it yet, so its process ID is still there.
            other.kill().unwrap();
            eventually("the other one has ended", || {
                let id = other.id().to_string();
                let out = Command::new("ps").args(["-o", "stat=", "-p", &id]).output();
                out.unwrap().stdout.trim_ascii_start().starts_with(b"Z")
            });
            window.command("edit a.txt").await;
            let says = "An editor ended before it saved a.txt. Its text is still there.";
            let open = asks(&mut window, says).await;
            answer(&mut window, &open, Some(0)).await;
            sees(&mut window, "the text", |s| first_row(s).ends_with("lost")).await;
            other.wait().unwrap();
        });
    });
}

#[test]
fn a_function_that_somebody_types_shows_all_its_lines() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            window.command("function! Sum()").await;
            let types = ["l", "e", "t", "enter", "x"];
            window.press(&types).await;
            sees(&mut window, "the lines before", |s| {
                s.command_line().is_some_and(|line| {
                    line.text.trim() == "x"
                        && line.before.len() == 2
                        && line.before[1].trim() == "let"
                })
            })
            .await;
            window.press(&["escape"]).await;
            sees(&mut window, "no line", |s| s.command_line().is_none()).await;
        });
    });
}

#[test]
fn what_a_plugin_says_while_somebody_types_a_command_is_no_list() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            let says = "for _, n in ipairs({ 1, 2, 3 }) do vim.api.nvim_echo({ { 'p' .. n } }, true, {}) end";
            let command = format!("lua vim.defer_fn(function() {says} end, 300)");
            window.command(&command).await;
            window.press(&[":", "l", "e", "t"]).await;
            sees(&mut window, "the last one", |s| {
                last(s) == Some((Level::Info, "p3", 1)) && s.command_line().is_some()
            })
            .await;
            window
                .press(&["space", "g", ":", "x", "=", "1", "enter"])
                .await;
            window.settle().await;
            assert!(first_row(window.screen()).ends_with("line 1"));
        });
    });
}

#[test]
fn text_that_no_pane_shows_comes_back_from_its_note() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        let other = editors.edit("shop/b.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut right = window(&connection, &other).await;
            right
                .press(&["i", "m", "i", "n", "e", "space", "escape"])
                .await;
            right.command("execute 'close!'").await;
            let mut window = window(&connection, &pane).await;
            sees(&mut window, "the note", |s| {
                s.notes().0.iter().any(|note| note.offer.is_some())
            })
            .await;
            // Others do not take its place, and an agent sees it too.
            let says = "for n = 1, 4 do vim.api.nvim_echo({ { 'Note ' .. n, 'WarningMsg' } }, true, {}) end";
            editors.lua(&pane, &format!("(function() {says} return 1 end)()"));
            sees(&mut window, "the others", |s| {
                last(s).is_some_and(|(_, text, _)| text == "Note 4")
            })
            .await;
            let all = list(&editors.home);
            let titles: Vec<_> = all.iter().map(|one| &one["title"]).collect();
            assert!(titles.ends_with(&[&json!("Note 2"), &json!("Note 3"), &json!("Note 4")]));
            assert_eq!(
                all[0]["from"],
                json!({"who": "kea", "pane": pane.parse::<u64>().unwrap()})
            );
            assert_eq!(all[0]["actions"][0]["label"], "Show it");
            let shows = words(&all[0]);
            editors
                .home
                .call(&shows.iter().map(|word| &word[..]).collect::<Vec<_>>());
            sees(&mut window, "the text", |s| first_row(s).contains("mine ")).await;
            sees(&mut window, "no offer any more", |s| {
                s.notes().0.iter().all(|note| note.offer.is_none())
            })
            .await;
            eventually("the list offers it no more", || {
                list(&editors.home)[0].get("actions").is_none()
            });
            window.command("write").await;
            window.settle().await;
            // An error of a new Neovim in the same pane takes the place of no older one.
            editors.home.call(&["editor", "restart", &pane]);
            editors.lua(&pane, &format!("(function() {says} return 1 end)()"));
            eventually("the new ones are there", || list(&editors.home).len() == 9);
            let gone = ["editor", "bring", &pane, "999"];
            assert_eq!(editors.home.fails(&gone).0, 1);
        });
    });
}

/// On a busy machine, Neovim can begin before the login shell said what its PATH is.
#[test]
fn an_editor_that_began_too_early_gets_the_environment_and_its_language_servers() {
    on_each(|folder| {
        let mut editors = editors(folder);
        let home = editors.home.path.clone();
        let init =
            "vim.env.PATH = '/theirs:' .. vim.env.PATH .. ':/last'\nvim.env.MINE = 'theirs'\n";
        fs::write(setup_folder(&editors.home).join("init.lua"), init).unwrap();
        fs::create_dir_all(home.join("bin")).unwrap();
        let helper = home.join("bin/lua-language-server");
        let script = format!(
            "#!/bin/sh\necho x >>'{}/began'\nexec cat >/dev/null\n",
            home.display()
        );
        fs::write(&helper, script).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(home.join("shop/a.lua"), "x = 1\n").unwrap();
        editors.kill_server();
        editors.serve_with_slow_login(folder, "export MINE=login LATE=1");
        let out = editors
            .home
            .kea(&["edit", &editors.first, "shop/a.lua", "--json"]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(said.contains("so this program has a short one"), "{said}");
        let opened: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let pane = opened["pane"].to_string();
        let runs = "vim.fn.executable('lua-language-server')";
        assert_eq!(editors.lua(&pane, runs), "0");

        fs::write(home.join("go"), "").unwrap();
        eventually("its server starts", || home.join("began").exists());
        assert_eq!(editors.lua(&pane, runs), "1");
        assert_eq!(editors.lua(&pane, "vim.env.LATE"), "1");
        assert_eq!(editors.lua(&pane, "vim.env.MINE"), "theirs");
        let path = editors.lua(&pane, "vim.env.PATH");
        assert!(
            path.starts_with("/theirs:") && path.ends_with(":/last"),
            "{path}"
        );
        let once = |one: &str| path.split(':').filter(|folder| *folder == one).count();
        assert_eq!((once("/bin"), once("/theirs")), (1, 1), "{path}");
    });
}

#[test]
fn a_word_that_nobody_knows_says_so_and_why() {
    on_each(|folder| {
        let editors = editors(folder);
        let nothing = "Nothing is known about this word";
        // No server is there for the first one, and the program of the second one is not there. The third one has help.
        let server = [
            "The Lua helper does not start.",
            "lua_ls: lua-language-server is not on the PATH of your login shell.",
        ];
        for (file, says) in [("a.txt", ["", ""]), ("a.lua", server), ("a.vim", ["", ""])] {
            fs::write(editors.home.path.join("shop").join(file), "nosuchword\n").unwrap();
            let pane = editors.edit(&format!("shop/{file}"), &[]);
            block_on(async {
                let mut window = window(&open(&editors.home).await, &pane).await;
                window.press(&["K"]).await;
                sees(&mut window, nothing, |s| {
                    last(s) == Some((Level::Info, nothing, 1))
                })
                .await;
                let note = window.screen().notes().0.last().unwrap().says.clone();
                assert_eq!([&note.text[..], &note.details[..]], says);
                // Who types the name of the manual reads about the manual.
                window.command("Man nosuchword").await;
                sees(&mut window, "the words of Neovim", |s| {
                    last(s).is_some_and(|(_, text, _)| text.contains("no manual entry"))
                })
                .await;
            });
        }
    });
}

#[test]
fn a_change_of_the_setup_offers_a_restart_that_saves_first() {
    on_each(|folder| {
        let editors = Editors::with_setup(folder, Some("vim.g.version = 1\n"));
        let pane = editors.edit("shop/a.txt", &[]);
        let opened = editors.home.call(&["editor", "setup", &editors.first]);
        let setup = opened["pane"].to_string();
        block_on(async {
            let connection = open(&editors.home).await;
            let mut text = window(&connection, &pane).await;
            text.press(&["i", "m", "i", "n", "e", "escape"]).await;
            let mut window = window(&connection, &setup).await;
            let offers = |s: &Screen| {
                let notes = &s.notes().0;
                notes.iter().any(|note| note.offer == Some(Offer::Restart))
            };
            // Saved without a change, and then a change that goes again.
            window.command("write").await;
            window.command("s/1/2/ | s/2/1/ | write").await;
            window.settle().await;
            assert!(!offers(window.screen()));
            window.command("s/1/2/ | write").await;
            sees(&mut window, "the offer", offers).await;
            let restart = words(&list(&editors.home)[0]);
            editors
                .home
                .call(&restart.iter().map(|word| &word[..]).collect::<Vec<_>>());
            sees(&mut window, "the question", |s| {
                s.question()
                    .is_some_and(|q| q.says.contains("Save a.txt before the editor restarts?"))
            })
            .await;
            let question = window.screen().question().unwrap().number;
            let choice = Some(0);
            let answer = Typed::Answer { question, choice };
            window.input.send_whole(answer.encode()).await;
            sees(&mut window, "no question", |s| s.question().is_none()).await;
        });
        let file = editors.home.path.join("shop/a.txt");
        eventually("the text is saved", || {
            std::fs::read_to_string(&file).is_ok_and(|text| text.starts_with("mine"))
        });
        eventually("the editor of the text has the new setup", || {
            let shown = editors.home.kea(&["editor", "show", &pane]);
            shown.status.success() && editors.lua(&pane, "vim.g.version") == "2"
        });
    });
}

#[test]
fn the_work_of_a_language_server_is_one_line_until_it_ends() {
    on_each(|folder| {
        let editors = editors(folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            let works = |kind: &str| {
                let value = format!("{{ kind = '{kind}', title = 'Indexing', percentage = 40 }}");
                let data =
                    format!("{{ client_id = 1, params = {{ token = 1, value = {value} }} }}");
                format!("lua vim.api.nvim_exec_autocmds('LspProgress', {{ data = {data} }})")
            };
            window.command(&works("begin")).await;
            sees(&mut window, "the work", |s| {
                let last = last(s);
                last == Some((Level::Progress, "language server: Indexing\u{2026} 40%", 1))
            })
            .await;
            window.command(&works("end")).await;
            sees(&mut window, "nothing", |s| s.notes().0.is_empty()).await;
        });
    });
}
