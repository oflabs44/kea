//! The command line of an editor: Neovim does the work, and a window gets it as data. And what `:q` and its
//! relatives do to panes.

use std::fs;
use std::path::Path;
use std::time::Duration;

use kea_client::{Connection, Draws};
use kea_nvim::command::{CommandLine, Kind, Source};
use kea_nvim::screen::Screen;
use serde_json::Value;
use tokio::time::{Instant, sleep};

use crate::editor::{Editors, neovims, setup_folder};
use crate::pictures::{Window, room};
use crate::streams::{block_on, open};

/// With the keys of Kea's own setup, and some mappings of a person.
const INIT: &str = "
vim.o.scrolloff = 0
vim.keymap.set('n', 'X', ':let g:ran = 1<CR>')
vim.keymap.set('n', 'Y', ':echo ')
vim.keymap.set('n', 'Q', ':q<CR>')
vim.keymap.set('n', 'C', '<Cmd>q<CR>')
vim.keymap.set('n', 'L', function() vim.cmd.quit() end)
vim.keymap.set('n', 'B', '<Cmd>q!<CR>')
vim.keymap.set('n', 'H', '<Cmd>close<CR>')
vim.keymap.set('n', 'F', function()
  if not pcall(vim.cmd.quit) then
    vim.api.nvim_win_close(0, true)
  end
end)
vim.keymap.set('n', 'W', '<Cmd>wq<CR>')
vim.keymap.set('n', 'U', function()
  vim.defer_fn(function()
    local b = vim.fn.bufadd('b.txt')
    vim.fn.bufload(b)
    vim.fn.setbufline(b, 1, 'UNSEEN')
  end, 1000)
end)
vim.g.asked = 0
vim.api.nvim_create_user_command('Slow', '', { nargs = 1, complete = function()
  vim.g.asked = vim.g.asked + 1
  vim.uv.sleep(200)
  return { 'abcdefgh' }
end })
";

fn editors(folder: &Path) -> Editors {
    let editors = Editors::new(folder);
    let setup = setup_folder(&editors.home);
    fs::remove_file(setup.join("init.vim")).unwrap();
    fs::write(setup.join("init.lua"), INIT).unwrap();
    editors
}

async fn window(connection: &Connection, pane: &str) -> Window {
    let own = Some(room((60, 12), (100, 30)));
    let draws = vec![Draws::CommandLine];
    let mut window = Window::drawing(connection, pane, own, draws).await;
    window.press(&[]).await;
    sees(&mut window, "the pane has the keys", |screen| {
        screen.pane().is_current
    })
    .await;
    window
}

/// Waits until this is so, also when it is so already.
async fn sees(window: &mut Window, what: &str, so: impl Fn(&Screen) -> bool) {
    if !so(window.screen()) {
        let what = format!("{what}, after {:?}", line(window));
        window.until(&what, so).await;
    }
}

async fn keys(window: &mut Window, text: &str) {
    let keys: Vec<_> = text.chars().map(String::from).collect();
    let keys: Vec<_> = keys.iter().map(String::as_str).collect();
    window.press(&keys).await;
}

fn line(window: &Window) -> Option<CommandLine> {
    window.screen().command_line()
}

async fn until_typed(window: &mut Window, whole: &str) -> CommandLine {
    sees(window, whole, |screen| {
        (screen.command_line()).is_some_and(|line| line.whole() == whole)
    })
    .await;
    line(window).unwrap()
}

async fn until_closed(window: &mut Window) {
    sees(window, "no command line", |screen| {
        screen.command_line().is_none()
    })
    .await;
}

fn on_disk(editors: &Editors, file: &str) -> String {
    fs::read_to_string(editors.home.path.join("shop").join(file)).unwrap()
}

/// The panes of the first tab that have an editor, and those that are hidden.
fn panes(editors: &Editors) -> (Vec<String>, Vec<String>) {
    let project = &editors.home.client().state().projects[0];
    let shown = super::panes(&project.tabs[0].layout, None);
    let shown = shown.iter().map(|pane| pane.id.0.to_string());
    let hidden = project
        .hidden
        .iter()
        .map(|hidden| hidden.pane.id.0.to_string());
    (
        shown.filter(|id| *id != editors.first).collect(),
        hidden.collect(),
    )
}

#[test]
fn a_command_line_is_data_and_stays_the_work_of_neovim() {
    for folder in neovims() {
        let editors = editors(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;

            // Completion shows as one types, and Tab takes it.
            keys(&mut window, ":").await;
            let empty = until_typed(&mut window, ":").await;
            assert_eq!((empty.kind, empty.list), (Kind::Command, None));
            keys(&mut window, "setf").await;
            sees(&mut window, "the completion", |screen| {
                let list = screen.command_line().and_then(|line| line.list);
                list.is_some_and(|list| list.rows == ["setfiletype"])
            })
            .await;
            window.press(&["tab"]).await;
            let taken = until_typed(&mut window, ":setfiletype").await;
            let list = taken.list.unwrap();
            assert_eq!((list.source, list.chosen), (Source::Completion, Some(0)));
            window.press(&["escape"]).await;
            until_closed(&mut window).await;

            // Neovim says which rows are names of files, so the window gives them their signs.
            fs::create_dir(editors.home.path.join("shop/sub")).unwrap();
            for (typed, source) in [(":e s", Source::Files), (":setf", Source::Completion)] {
                keys(&mut window, typed).await;
                sees(&mut window, typed, |screen| {
                    let list = screen.command_line().and_then(|line| line.list);
                    list.is_some_and(|list| {
                        list.source == source
                            && (source != Source::Files
                                || list.rows.iter().any(|row| row.ends_with('/')))
                    })
                })
                .await;
                window.press(&["escape"]).await;
                until_closed(&mut window).await;
            }
            fs::remove_dir(editors.home.path.join("shop/sub")).unwrap();

            // An agent sees it, and so does a window that knows nothing of it.
            keys(&mut window, ":%s/line 1$/LINE").await;
            let at = until_typed(&mut window, ":%s/line 1$/LINE").await.at;
            assert_eq!(at, "%s/line 1$/LINE".len());
            sees(&mut window, "the preview of the substitute", |screen| {
                let own = screen.pane().grid.and_then(|own| screen.grid(own));
                own.is_some_and(|grid| grid.text()[0].ends_with(" LINE"))
            })
            .await;
            let captured = editors.home.kea(&["capture", &pane, "--json"]);
            let notice = String::from_utf8_lossy(&captured.stderr).into_owned();
            assert!(notice.contains(":%s/line 1$/LINE"), "{notice}");
            let captured: Value = serde_json::from_slice(&captured.stdout).unwrap();
            for said in [
                captured["command_line"].clone(),
                editors.home.call(&["editor", "show", &pane])["editor"]["command_line"].clone(),
            ] {
                assert_eq!(said, ":%s/line 1$/LINE");
            }
            let own = Some(room((60, 12), (100, 30)));
            let mut old = Window::attach(&connection, &pane, own).await;
            assert_eq!(line(&old), None);
            assert_eq!(old.screen().messages(), [":%s/line 1$/LINE"]);
            assert_eq!(old.screen().cursor().col, 16);
            keys(&mut window, "S").await;
            sees(&mut old, "a key in the old window", |screen| {
                screen.messages() == [":%s/line 1$/LINES"]
            })
            .await;
            window.press(&["escape"]).await;
            sees(&mut old, "the end in the old window", |screen| {
                screen.messages().is_empty() && Some(screen.cursor().grid) == screen.pane().grid
            })
            .await;
            until_closed(&mut window).await;
            // One that nobody ran leaves no pattern, which would light up its matches.
            assert_eq!(editors.lua(&pane, "vim.fn.getreg('/')"), "");

            // A register, and an expression over the command.
            window.press(&[":", "ctrl+r"]).await;
            sees(&mut window, "what Neovim waits for", |screen| {
                screen
                    .command_line()
                    .is_some_and(|line| line.pending.is_some())
            })
            .await;
            keys(&mut window, "=6*7").await;
            let over = until_typed(&mut window, "=6*7").await;
            assert_eq!(over.kind, Kind::Expression { in_command: true });
            window.press(&["enter"]).await;
            until_typed(&mut window, ":42").await;
            window.press(&["escape"]).await;
            until_closed(&mut window).await;
            window.press(&["V", "j", ":"]).await;
            until_typed(&mut window, ":'<,'>").await;
            window.press(&["escape"]).await;
            until_closed(&mut window).await;
        });
    }
}

#[test]
fn a_mapping_flashes_nothing_and_history_is_a_list() {
    for folder in neovims() {
        let editors = editors(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            // One that runs a command, a macro, and the last command again.
            for keys in [&["X"][..], &["q", "a", "X", "q"], &["@", "a"], &["@", ":"]] {
                window.press(keys).await;
                while let Ok(news) =
                    tokio::time::timeout(Duration::from_millis(300), window.next()).await
                {
                    assert!(!news || line(&window).is_none(), "{keys:?}");
                }
            }
            // One that leaves it open.
            window.press(&["Y"]).await;
            until_typed(&mut window, ":echo ").await;
            window.press(&["escape"]).await;
            until_closed(&mut window).await;

            window.command("let g:one = 1").await;
            window.command("let g:two = 2").await;
            window.press(&["q", ":"]).await;
            sees(&mut window, "the history", |screen| {
                screen
                    .command_line()
                    .is_some_and(|line| line.list.is_some())
            })
            .await;
            let list = line(&window).unwrap().list.unwrap();
            assert_eq!(list.source, Source::History);
            assert_eq!(list.rows[..2], ["let g:two = 2", "let g:one = 1"]);
            keys(&mut window, "one").await;
            sees(&mut window, "only what has the letters", |screen| {
                let list = screen.command_line().and_then(|line| line.list);
                list.is_some_and(|list| list.rows == ["let g:one = 1"])
            })
            .await;
            window.press(&["down"]).await;
            let taken = until_typed(&mut window, ":let g:one = 1").await;
            assert_eq!(taken.list.unwrap().chosen, Some(0));
            window.press(&["up"]).await;
            until_typed(&mut window, ":one").await;
            window.press(&["escape"]).await;
            until_closed(&mut window).await;

            // The arrows without a list, and into the one of the completion.
            window.press(&[":", "up"]).await;
            until_typed(&mut window, ":one").await;
            window.press(&["up"]).await;
            until_typed(&mut window, ":let g:two = 2").await;
            window.press(&["down"]).await;
            until_typed(&mut window, ":one").await;
            window.press(&["escape"]).await;
            until_closed(&mut window).await;
            keys(&mut window, ":setf").await;
            sees(&mut window, "the completion", |screen| {
                screen
                    .command_line()
                    .is_some_and(|line| line.list.is_some())
            })
            .await;
            window.press(&["down"]).await;
            until_typed(&mut window, ":setfiletype").await;
            window.press(&["escape"]).await;
            until_closed(&mut window).await;
            // Left goes into the text, and takes nothing of the list.
            keys(&mut window, ":setf").await;
            sees(&mut window, "the completion", |screen| {
                screen
                    .command_line()
                    .is_some_and(|line| line.list.is_some())
            })
            .await;
            window.press(&["left", "backspace"]).await;
            until_typed(&mut window, ":sef").await;
            window.press(&["escape"]).await;
            until_closed(&mut window).await;
            // A slow completion holds up one key, or the next one too, and not each of them.
            keys(&mut window, ":Slow ").await;
            // Neovim does not say that a command with a completion in Lua has one.
            sees(&mut window, "the completion of a plugin", |screen| {
                let list = screen.command_line().and_then(|line| line.list);
                list.is_some_and(|list| list.rows == ["abcdefgh"])
            })
            .await;
            for end in 0..7 {
                until_typed(&mut window, &format!(":Slow {}", &"abcdef"[..end.min(6)])).await;
                sleep(Duration::from_millis(250)).await;
                if end < 6 {
                    keys(&mut window, &"abcdef"[end..=end]).await;
                }
            }
            window.press(&["escape"]).await;
            until_closed(&mut window).await;
            let asked: u32 = editors.lua(&pane, "vim.g.asked").parse().unwrap();
            assert!((1..=2).contains(&asked), "{asked}");
        });
    }
}

#[test]
fn a_search_is_data_and_a_question_stays_on_the_card() {
    for folder in neovims() {
        let editors = editors(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            keys(&mut window, "?line 5").await;
            let search = until_typed(&mut window, "?line 5").await;
            assert_eq!(search.kind, Kind::Search { back: true });
            // "line 5", and "line 50" to "line 59" when the file has them.
            let count = async |window: &mut Window, count: Option<u64>| {
                sees(window, &format!("{count:?} matches"), |screen| {
                    let line = screen.command_line();
                    line.is_some_and(|line| line.matches.map(|n| n.count) == count)
                })
                .await;
            };
            let lines = on_disk(&editors, "a.txt").matches("line 5").count();
            count(&mut window, Some(lines as u64)).await;
            // It has to end there.
            keys(&mut window, "$?e").await;
            count(&mut window, Some(1)).await;
            window.press(&["ctrl+u"]).await;
            count(&mut window, None).await;
            // In brackets, the sign is one of the characters.
            keys(&mut window, "[?l]ine 5$").await;
            count(&mut window, Some(1)).await;
            window.press(&["ctrl+u"]).await;
            count(&mut window, None).await;
            keys(&mut window, "nowhere").await;
            count(&mut window, Some(0)).await;
            window.press(&["escape"]).await;
            until_closed(&mut window).await;

            // Neovim would need long to know that a large text has no match, and hold up the keys.
            window.command("enew").await;
            window
                .command("call setline(1, repeat([repeat('ab ', 40)], 200000))")
                .await;
            keys(&mut window, "/a.*b.*x").await;
            until_typed(&mut window, "/a.*b.*x").await;
            let quiet = Duration::from_millis(1500);
            while tokio::time::timeout(quiet, window.next()).await.is_ok() {}
            assert_eq!(line(&window).unwrap().matches, None);
            window.press(&["escape"]).await;
            until_closed(&mut window).await;

            window.command("call input('Name: ', 'a b')").await;
            sees(&mut window, "the question", |screen| {
                screen.messages() == ["Name: a b"] && screen.cursor().col == 9
            })
            .await;
            assert_eq!(line(&window), None);
            window.press(&["escape"]).await;
            window
                .command("call confirm('Sure?', \"&Yes\\n&No\")")
                .await;
            sees(&mut window, "the choice", |screen| {
                let said = screen.messages().join("|");
                said.starts_with("Sure?|") && said.contains("[Y]es")
            })
            .await;
            // It also says on the standard error that Neovim waits.
            let out = editors.home.kea(&["capture", &pane, "--json"]);
            let out: Value = serde_json::from_slice(&out.stdout).unwrap();
            let asked = out["command_line"].as_str().unwrap();
            assert!(asked.contains("[Y]es"), "{asked}");
            window.press(&["y"]).await;
            sees(&mut window, "no question", |screen| {
                !screen.messages().join("|").contains("[Y]es")
            })
            .await;
        });
    }
}

#[test]
fn a_quit_that_somebody_types_closes_the_pane_and_asks_about_text() {
    for folder in neovims() {
        let editors = editors(&folder);
        // It keeps this Neovim alive, in the same tab.
        let other = editors.edit("shop/b.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            // Not a wait that holds this thread: the keys go out on it.
            let gone = async |pane: &str, how: &str| {
                let until = Instant::now() + Duration::from_secs(15);
                let is_there = || {
                    let (shown, hidden) = panes(&editors);
                    [shown, hidden].concat().contains(&pane.to_owned())
                };
                while is_there() {
                    assert!(Instant::now() < until, "the pane is there after {how}");
                    sleep(Duration::from_millis(50)).await;
                }
            };
            for (typed, saves) in [
                (":q", None),
                (":q", Some("save")),
                ("ZQ", None),
                ("ZZ", None),
            ] {
                let before = on_disk(&editors, "a.txt");
                let pane = editors.edit("shop/a.txt", &[]);
                let mut window = window(&connection, &pane).await;
                if saves.is_some() || typed != ":q" {
                    window.press(&["g", "g", "i", "x", "escape"]).await;
                }
                keys(&mut window, typed).await;
                if typed == ":q" {
                    window.press(&["enter"]).await;
                }
                if saves.is_some() {
                    sees(&mut window, "the question", |screen| {
                        screen
                            .messages()
                            .join(" ")
                            .contains("Save a.txt before it closes?")
                    })
                    .await;
                    // This window has the question as rows, so its key is the answer.
                    window.press(&["s"]).await;
                }
                gone(&pane, typed).await;
                let is_changed = on_disk(&editors, "a.txt") != before;
                assert_eq!(is_changed, saves.is_some() || typed == "ZZ", "{typed}");
            }

            // What somebody dropped is not there when the file opens again.
            let pane = editors.edit("shop/a.txt", &[]);
            editors.press(&pane, &["i", "D", "R", "O", "P", "escape"]);
            editors
                .home
                .call(&["pane", "close", &pane, "--unsaved", "drop"]);
            gone(&pane, "drop").await;
            let pane = editors.edit("shop/a.txt", &[]);
            let shown = editors.home.call(&["editor", "read", &pane]);
            assert!(!shown.to_string().contains("DROP"));

            // A window over the one of the pane goes first. A mapping is Neovim's.
            let mut own = window(&connection, &pane).await;
            own.command("new | setlocal buftype=nofile | call setline(1, 'covers')")
                .await;
            sees(&mut own, "the list", |screen| {
                let grid = screen.pane().grid.and_then(|own| screen.grid(own));
                grid.is_some_and(|grid| grid.text().join(" ").contains("covers"))
            })
            .await;
            own.press(&["escape", ":", "q", "enter"]).await;
            sees(&mut own, "the file", |screen| {
                let grid = screen.pane().grid.and_then(|own| screen.grid(own));
                grid.is_some_and(|grid| grid.text().join(" ").contains("line 2"))
            })
            .await;

            // Nobody is there to ask about the keys of a command.
            editors.press(&pane, &["i", "x", "escape", ":", "q", "enter"]);
            sees(&mut own, "no answer", |screen| {
                screen.messages().join(" ").contains("E37")
            })
            .await;

            // Why a file could not be written, in the words of Neovim alone.
            let readonly = ":set readonly".chars().map(String::from);
            let readonly: Vec<_> = readonly.chain(["enter".to_owned()]).collect();
            let readonly: Vec<_> = readonly.iter().map(String::as_str).collect();
            editors.press(&pane, &readonly);
            let refused = (editors.home).kea(&["pane", "close", &pane, "--unsaved", "save"]);
            let refused = String::from_utf8_lossy(&refused.stderr).into_owned();
            assert!(refused.contains("Neovim says: E45"), "{refused}");
            own.command("set noreadonly").await;

            // All of the tab: it asks once. A float is no pane, and closes nothing else.
            let float = "{'relative': 'editor', 'row': 1, 'col': 1, 'width': 9, 'height': 2}";
            own.command(&format!("call nvim_open_win(0, v:true, {float})"))
                .await;
            own.command("qa").await;
            sees(&mut own, "one question", |screen| {
                screen
                    .messages()
                    .join(" ")
                    .contains("Save a.txt before it closes?")
            })
            .await;
            editors.answer(&pane, "close without saving");
            gone(&pane, "all").await;
            gone(&other, "all").await;

            // Text that never had a file.
            let pane = editors.edit("shop/a.txt", &[]);
            let mut own = window(&connection, &pane).await;
            own.command("enew").await;
            own.press(&["i", "x", "escape", ":", "q", "enter"]).await;
            question(&mut own, "This text has no file name").await;
            // The safe one is the first.
            editors.answer(&pane, "keep it open");
            assert_eq!(panes(&editors).0, [pane]);
        });
    }
}

/// Changes a file that no window shows, as an agent can.
fn change_unseen(editors: &Editors, pane: &str, file: &str) {
    let load = format!(":let b = bufadd('{file}') | call bufload(b)");
    editors.type_text(pane, &format!("{load} | call setbufline(b, 1, 'UNSEEN')"));
    editors.press(pane, &["enter"]);
    let modified = format!("vim.bo[vim.fn.bufnr('{file}')].modified");
    assert_eq!(editors.lua(pane, &modified), "true");
}

/// Not a wait that holds this thread: the keys go out on it.
async fn until_gone(editors: &Editors, pane: &str) {
    let until = Instant::now() + Duration::from_secs(15);
    while panes(editors).0.contains(&pane.to_owned()) {
        assert!(Instant::now() < until, "the pane is still there");
        sleep(Duration::from_millis(50)).await;
    }
}

/// Waits for this question. The window has it as rows.
async fn question(window: &mut Window, says: &str) {
    sees(window, says, |screen| {
        screen.messages().join(" ").contains(says)
    })
    .await;
}

/// The number of the buffer that has this file.
fn buffer(editors: &Editors, pane: &str, file: &str) -> u64 {
    let number = editors.lua(pane, &format!("vim.fn.bufnr('{file}')"));
    number.parse().unwrap()
}

#[test]
fn closing_drops_and_saves_only_text_that_somebody_named() {
    for folder in neovims() {
        for how in ["drop", "save"] {
            let editors = editors(&folder);
            // The last pane of this Neovim.
            let pane = editors.edit("shop/a.txt", &[]);
            let before = on_disk(&editors, "b.txt");
            editors.press(&pane, &["i", "x", "escape"]);
            let first = buffer(&editors, &pane, "a.txt");
            change_unseen(&editors, &pane, "b.txt");
            let close = ["pane", "close", &pane, "--unsaved", how];
            let named = |buffers: &str| {
                let args = [&close[..], &["--buffers", buffers]].concat();
                editors.home.call(&args)
            };
            let kept = named(&format!("[{first}]"));
            assert_eq!(kept["closed"], "kept", "{kept}");
            assert_eq!(kept["files"], serde_json::json!(["a.txt", "b.txt"]));

            // Without `buffers`, only what the pane shows can go.
            let (_, reason, why) = editors.home.fails(&close);
            assert_eq!(reason, "unsaved");
            assert!(why.contains("shop/b.txt"), "{why}");
            assert_eq!(on_disk(&editors, "b.txt"), before);
            assert_eq!(
                editors.lua(&pane, "#vim.fn.getbufinfo({ bufmodified = 1 })"),
                "2"
            );

            assert_eq!(named(&kept["buffers"].to_string())["closed"], "ended");
            let is_saved = on_disk(&editors, "b.txt").starts_with("UNSEEN");
            assert_eq!(is_saved, how == "save");
        }
    }
}

#[test]
fn a_question_that_named_less_than_there_is_now_comes_again() {
    for folder in neovims() {
        for choice in ["close without saving", "save and close"] {
            let editors = editors(&folder);
            let pane = editors.edit("shop/a.txt", &[]);
            let before = on_disk(&editors, "b.txt");
            block_on(async {
                let connection = open(&editors.home).await;
                let mut own = window(&connection, &pane).await;
                own.press(&["i", "x", "escape"]).await;
                // While the question is open, as an agent can.
                own.press(&["U"]).await;
                own.command("q").await;
                question(&mut own, "Save a.txt before it closes?").await;
                sleep(Duration::from_millis(1500)).await;
                editors.answer(&pane, choice);
                question(&mut own, "Save a.txt and b.txt before they close?").await;
                assert_eq!(on_disk(&editors, "b.txt"), before);
                editors.answer(&pane, choice);
                until_gone(&editors, &pane).await;
                let is_saved = on_disk(&editors, "b.txt").starts_with("UNSEEN");
                assert_eq!(is_saved, choice == "save and close");
            });
        }
    }
}

#[test]
fn one_answer_about_two_panes_closes_both_or_none() {
    for folder in neovims() {
        let editors = editors(&folder);
        let other = editors.edit("shop/b.txt", &[]);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            editors.press(&pane, &["i", "x", "escape"]);
            let first = buffer(&editors, &pane, "a.txt");
            change_unseen(&editors, &pane, "c.txt");
            let with = format!("[{other}]");
            let answer = |buffers: &str| {
                let close = ["pane", "close", &pane, "--unsaved", "drop"];
                let about = ["--buffers", buffers, "--with", &with];
                editors.home.call(&[&close[..], &about].concat())
            };
            let kept = answer(&format!("[{first}]"));
            assert_eq!(kept["closed"], "kept");
            assert_eq!(kept["files"], serde_json::json!(["a.txt", "c.txt"]));
            assert_eq!(panes(&editors).0.len(), 2);
            assert_eq!(answer(&kept["buffers"].to_string())["closed"], "ended");
            until_gone(&editors, &other).await;
            assert_eq!(panes(&editors), (vec![], vec![]));
        });
    }
}

#[test]
fn a_mapping_to_quit_asks_and_a_script_hides_no_text_without_a_word() {
    for folder in neovims() {
        let editors = editors(&folder);
        editors.edit("shop/b.txt", &[]);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut own = window(&connection, &pane).await;
            keys(&mut own, "ix").await;
            own.press(&["escape"]).await;
            for mapping in ["Q", "C", "L"] {
                own.press(&[mapping]).await;
                question(&mut own, "Save a.txt before it closes?").await;
                let said = own.screen().messages().join(" ");
                assert!(!said.contains("E37"), "{mapping}: {said}");
                editors.answer(&pane, "keep it open");
                sees(&mut own, "no question", |screen| {
                    !screen.messages().join(" ").contains("Save a.txt")
                })
                .await;
            }
            assert!(panes(&editors).0.contains(&pane));
            assert_eq!(editors.lua(&pane, "vim.bo.bufhidden"), "");

            // What runs by itself is Neovim's own, and so is `:close`.
            let other = editors.edit("shop/b.txt", &[]);
            let mut beside = window(&connection, &other).await;
            let notes = async |beside: &mut Window| {
                sees(beside, "a note", |screen| {
                    screen.messages().join(" ").contains("a.txt is not saved")
                })
                .await;
            };
            let win = "vim.fn.win_findbuf(vim.fn.bufnr('a.txt'))[1]";
            let quit = format!("vim.api.nvim_win_call({win}, function() vim.cmd('q') end)");
            beside
                .command(&format!("lua vim.defer_fn(function() {quit} end, 100)"))
                .await;
            notes(&mut beside).await;
            until_gone(&editors, &pane).await;
            beside.press(&["escape"]).await;
            sees(&mut beside, "no note", |screen| {
                screen.messages().is_empty()
            })
            .await;

            for closes in ["H", "F"] {
                let again = editors.edit("shop/a.txt", &[]);
                let mut own = window(&connection, &again).await;
                own.press(&[closes]).await;
                notes(&mut beside).await;
                until_gone(&editors, &again).await;
                beside.press(&["escape"]).await;
                sees(&mut beside, "no note", |screen| {
                    screen.messages().is_empty()
                })
                .await;
            }

            // One that saves has nothing to ask.
            let again = editors.edit("shop/a.txt", &[]);
            let mut own = window(&connection, &again).await;
            let before = on_disk(&editors, "a.txt");
            own.press(&["W"]).await;
            until_gone(&editors, &again).await;
            assert_ne!(on_disk(&editors, "a.txt"), before);

            // With `!`, nothing asks, and the text is gone.
            let again = editors.edit("shop/a.txt", &[]);
            let mut own = window(&connection, &again).await;
            keys(&mut own, "iy").await;
            own.press(&["escape", "B"]).await;
            until_gone(&editors, &again).await;
            assert_eq!(
                editors.lua(&other, "#vim.fn.getbufinfo({ bufmodified = 1 })"),
                "0"
            );
        });
    }
}
