//! The card at a word: a window gets as data what the language servers say about it, and what is wrong there.

use std::fs;
use std::path::Path;
use std::time::Duration;

use kea_client::{Connection, Draws};
use kea_nvim::card::{Card, GIVE, Part};
use kea_nvim::input::Input as Typed;
use kea_nvim::screen::Screen;
use serde_json::json;
use tokio::time::{Instant, sleep};

use crate::editor::Editors;
use crate::pictures::{Window, room};
use crate::streams::{block_on, open};
use crate::turns::on_each;

/// Two language servers. What they say about a word is in the word: `none`, `late`, or else its own name.
const INIT: &str = r#"
-- What `one` offers for it, when a test says so.
Offers = nil
local function start(name)
  return function(dispatchers)
    local id, has_ended = 0, false
    local answers = {
      initialize = function()
        local fixes = name == 'one' and { resolveProvider = true }
        return { capabilities = { hoverProvider = true, codeActionProvider = fixes, executeCommandProvider = { commands = { 'do' } } } }
      end,
      ['textDocument/hover'] = function(params)
        local at = params.position
        local line = vim.api.nvim_buf_get_lines(0, at.line, at.line + 1, false)[1]
        local word = vim.fn.matchstr(line, '\\k*\\%' .. (at.character + 1) .. 'c\\k*')
        local value = '```lua\nlocal ' .. word .. '\n```\n**' .. name .. '**'
        return word ~= 'none' and { contents = { kind = 'markdown', value = value } } or nil, word == 'late' and 900
      end,
      ['textDocument/codeAction'] = function(params)
        local range = params.context.diagnostics[1].range
        local change = { { range = range, newText = 'good' } }
        local uri = params.textDocument.uri
        if Offers then
          return { Offers({ changes = { [uri] = change, [(uri:gsub('a.txt', 'b.txt'))] = change } }) }
        end
        local edit = { changes = { [uri] = change } }
        return { { title = 'Make it good', kind = 'quickfix', data = edit } }
      end,
      ['codeAction/resolve'] = function(action)
        return vim.tbl_extend('force', action, { edit = action.data }), 300
      end,
      ['workspace/executeCommand'] = function(params)
        vim.schedule(function()
          dispatchers.server_request('workspace/applyEdit', { edit = params.arguments[1] })
        end)
      end,
    }
    return {
      request = function(method, params, callback)
        if has_ended then
          return false
        end
        id = id + 1
        local this, result, late = id, vim.NIL, nil
        if answers[method] then
          result, late = answers[method](params)
        end
        vim.defer_fn(function()
          callback(nil, result, this)
        end, late or 20)
        return true, this
      end,
      notify = function()
        return true
      end,
      is_closing = function()
        return has_ended
      end,
      terminate = function()
        has_ended = true
        vim.schedule(function()
          dispatchers.on_exit(0, 0)
        end)
      end,
    }
  end
end
vim.api.nvim_create_autocmd('FileType', { pattern = 'text', callback = function(event)
  for _, name in ipairs({ 'one', 'two' }) do
    vim.lsp.start({ name = name, cmd = start(name), root_dir = vim.fn.getcwd() }, { bufnr = event.buf })
  end
end })
function Wrong(line, from, to)
  local range = { start = { line = line, character = from }, ['end'] = { line = line, character = to } }
  local client = vim.lsp.get_clients({ bufnr = 0, name = 'one' })[1]
  vim.diagnostic.set(vim.lsp.diagnostic.get_namespace(client.id), 0, { {
    lnum = line, col = from, end_col = to, severity = 1, message = 'this is\nbad', source = 'test', code = 'B1',
    user_data = { lsp = { range = range, message = 'this is bad' } },
  } })
end
"#;

const TEXT: &str = "first none late\nbad word\nlast\n";

/// More than one at the word, and the worst one came first.
const THREE: &str = "lua local all = {} for n = 1, 3 do \
    all[n] = { lnum = 1, col = 0, end_col = 3, severity = n, message = 'bad' } end \
    vim.diagnostic.set(vim.api.nvim_create_namespace('three'), 0, all)";

fn editors(folder: &Path, more: &str) -> (Editors, String) {
    let editors = Editors::with_setup(folder, Some(&format!("{INIT}{more}")));
    fs::write(editors.home.path.join("shop/a.txt"), TEXT).unwrap();
    let pane = editors.edit("shop/a.txt", &[]);
    (editors, pane)
}

pub async fn window(connection: &Connection, pane: &str) -> Window {
    let draws = vec![Draws::CommandLine, Draws::Messages];
    let own = Some(room((60, 12), (100, 30)));
    let mut window = Window::drawing(connection, pane, own, draws).await;
    window.press(&[]).await;
    sees(&mut window, "the keys", |screen| screen.pane().is_current).await;
    // Both answer from now on.
    sleep(Duration::from_millis(300)).await;
    window
}

pub async fn sees(window: &mut Window, what: &str, so: impl Fn(&Screen) -> bool) {
    if !so(window.screen()) {
        let what = format!("{what}, after {:?}", window.screen().card());
        window.until(&what, so).await;
    }
}

pub async fn card(window: &mut Window, what: &str, so: impl Fn(&Card) -> bool) -> Card {
    sees(window, what, |s| s.card().is_some_and(|card| so(&card))).await;
    window.screen().card().unwrap()
}

pub async fn closes(window: &mut Window, what: &str) {
    sees(window, what, |screen| screen.card().is_none()).await;
}

fn texts(card: &Card) -> Vec<String> {
    card.parts.iter().map(Part::plain).collect()
}

fn says(word: &str, who: &str) -> String {
    format!("```lua\nlocal {word}\n```\n**{who}**")
}

#[test]
fn a_word_has_one_card_with_all_that_is_known_about_it() {
    on_each(|folder| {
        let (editors, pane) = editors(folder, "");
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window.press(&["K"]).await;
            let first = card(&mut window, "both answers", |card| card.parts.len() == 2).await;
            assert_eq!(texts(&first), [says("first", "one"), says("first", "two")]);
            assert_eq!((first.rows.0, first.cols.1 - first.cols.0), (0, 4));
            let Part::Said(said) = &first.parts[0] else {
                panic!("{first:?}");
            };
            let coloured = said.marks.iter().map(|(at, _)| &said.text[at.clone()]);
            assert!(coloured.clone().any(|word| word == "local"), "{said:?}");
            // An agent has no window, and reads it.
            let captured = editors.home.call(&["capture", &pane, "--layers"]);
            let layers = captured["layers"]["layers"].as_array().unwrap();
            let layer = layers.iter().find(|layer| layer["kind"] == "card").unwrap();
            assert_eq!(layer["screen"][1], json!("local first"));

            // The same key enters it, and Escape closes it.
            window.press(&["K"]).await;
            let entered = card(&mut window, "it is entered", |card| card.is_entered).await;
            assert_eq!(entered.number, first.number);
            window.press(&["escape"]).await;
            closes(&mut window, "Escape").await;

            // What is wrong is first, with what one can do.
            window.command("lua Wrong(1, 0, 3)").await;
            window.press(&["j", "K"]).await;
            let wrong = card(&mut window, "all of it", |card| card.parts.len() == 5).await;
            let texts = texts(&wrong);
            assert_eq!(texts[..2], ["this is\nbad (test B1)", "Make it good"]);
            assert_eq!(texts[2..4], [GIVE.to_owned(), says("bad", "one")]);
            let fix = |card| Typed::Fix { card, fix: 0 }.encode();
            // That of a card that is gone does nothing.
            window.input.send_whole(fix(wrong.number - 1)).await;
            window.input.send_whole(fix(wrong.number)).await;
            closes(&mut window, "the fix").await;
            sees(&mut window, "the good word", |screen| {
                let own = screen.pane().grid.and_then(|own| screen.grid(own));
                own.is_some_and(|grid| grid.text()[1].contains("good word"))
            })
            .await;
        });
    });
}

#[test]
fn the_keys_of_neovim_for_diagnostics_show_the_same_card() {
    on_each(|folder| {
        let (editors, pane) = editors(folder, "");
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window.command("lua Wrong(1, 0, 3)").await;
            for keys in [&["]", "d"][..], &["$", "ctrl+w", "d"]] {
                window.press(keys).await;
                let card = card(&mut window, "the diagnostic", |card| !card.parts.is_empty()).await;
                assert_eq!(texts(&card)[0], "this is\nbad (test B1)");
                window.press(&["escape"]).await;
                closes(&mut window, "Escape").await;
            }
        });
    });
}

#[test]
fn a_line_with_a_fault_says_it_from_everywhere_in_it() {
    on_each(|folder| {
        let (editors, pane) = editors(folder, "");
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window.command("lua Wrong(1, 0, 3)").await;
            // Beside it, first the fault and then the word.
            window.press(&["j", "$", "K"]).await;
            let beside = card(&mut window, "all of it", |card| card.parts.len() == 5).await;
            assert_eq!(texts(&beside)[0], "this is\nbad (test B1)");
            assert_eq!(texts(&beside)[3], says("word", "one"));
            window.press(&["escape"]).await;
            closes(&mut window, "Escape").await;

            // A click on what stands behind the line, from another one and from Visual mode.
            window.press(&["g", "g", "v"]).await;
            window.input.send_whole(Typed::Faults(1).encode()).await;
            let clicked = card(&mut window, "the fault", |card| card.parts.len() == 3).await;
            assert_eq!(texts(&clicked)[0], "this is\nbad (test B1)");
            let seen = editors.home.call(&["editor", "show", &pane]);
            let (line, mode) = (&seen["editor"]["cursor"]["line"], &seen["editor"]["mode"]);
            assert_eq!((line, mode), (&json!(2), &json!("normal")));
        });
    });
}

#[test]
fn a_fix_never_goes_into_a_text_that_changed_since() {
    on_each(|folder| {
        let (editors, pane) = editors(folder, "");
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window.command("lua Wrong(1, 0, 3)").await;
            window.press(&["j", "K"]).await;
            let wrong = card(&mut window, "all of it", |card| card.parts.len() == 5).await;
            let fix = Typed::Fix {
                card: wrong.number,
                fix: 0,
            };
            window.input.send_whole(fix.encode()).await;
            closes(&mut window, "the fix").await;
            // The server still thinks.
            window.press(&["O", "x", "y", "z", "escape"]).await;
            sees(&mut window, "a note", |screen| {
                let note = screen.notes().0.last();
                note.is_some_and(|note| note.says.title.starts_with("The text changed"))
            })
            .await;
            let rows = window.text();
            assert!(
                rows[1].ends_with("2 xyz") && rows[2].contains("3 bad word"),
                "{rows:?}"
            );
        });
    });
}

#[test]
fn a_setup_that_shows_what_is_wrong_by_itself_never_gives_the_card_the_keys() {
    on_each(|folder| {
        let own = "vim.keymap.set('n', 'X', function()
          vim.diagnostic.open_float(nil, { scope = 'cursor', focus = false })
        end)";
        let (editors, pane) = editors(folder, own);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window.command("lua Wrong(1, 4, 8)").await;
            // Its options count: nothing is wrong at this word.
            window.press(&["j", "X"]).await;
            window.settle().await;
            assert_eq!(window.screen().card(), None);
            window.press(&["w", "X"]).await;
            let first = card(&mut window, "the diagnostic", |card| !card.parts.is_empty()).await;
            window.press(&["X"]).await;
            window.settle().await;
            assert_eq!(window.screen().card(), Some(first));
        });
    });
}

#[test]
fn a_card_never_holds_up_a_key_and_never_comes_for_a_word_that_one_left() {
    on_each(|folder| {
        let (editors, pane) = editors(folder, "");
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            // The server still thinks.
            window.press(&["$", "K", "j", "0"]).await;
            let until = Instant::now() + Duration::from_millis(1300);
            while let Ok(whole) = tokio::time::timeout_at(until, window.next()).await {
                assert!(!whole || window.screen().card().is_none());
            }
            for _ in 0..5 {
                window.press(&["K", "a", "x", "y", "escape"]).await;
            }
            sees(&mut window, "all letters", |screen| {
                let own = screen.pane().grid.and_then(|own| screen.grid(own));
                own.is_some_and(|grid| grid.text()[1].contains("bxyxyxyxyxyad word"))
            })
            .await;
            window.settle().await;
            assert_eq!(window.screen().card(), None);

            // One word without a text says so in a note.
            window.press(&["k", "0", "w", "K"]).await;
            sees(&mut window, "a note", |screen| {
                let notes = &screen.notes().0;
                notes
                    .last()
                    .is_some_and(|note| note.says.title == "Nothing is known about this word")
            })
            .await;
        });
    });
}

#[test]
fn a_mouse_that_rests_on_a_word_opens_its_card_and_moves_nothing() {
    on_each(|folder| {
        let (editors, pane) = editors(folder, "");
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            let before = window.screen().cursor();
            let rows = window.text();
            let col = rows[0].find("first").unwrap() as u16;
            let hover = |cell| Typed::Hover(cell).encode();
            window.input.send_whole(hover(Some((1, col + 5)))).await;
            let word = card(&mut window, "the word", |card| card.parts.len() == 2).await;
            assert_eq!(texts(&word)[0], says("word", "one"));
            assert_eq!(
                (word.rows, word.cols),
                ((1, 1), (col as usize + 4, col as usize + 7))
            );
            // The same word again is the same card.
            window.input.send_whole(hover(Some((1, col + 6)))).await;
            window.settle().await;
            assert_eq!(
                window.screen().card().map(|card| card.number),
                Some(word.number)
            );
            window.input.send_whole(hover(None)).await;
            closes(&mut window, "it left").await;
            // Beside the text, and where nobody knows anything.
            for cell in [(1, 40), (9, col), (0, col + 7)] {
                window.input.send_whole(hover(Some(cell))).await;
            }
            window.settle().await;
            assert_eq!(window.screen().card(), None);
            assert_eq!(window.screen().notes().0, []);
            assert_eq!(window.screen().cursor(), before);
        });
    });
}

#[test]
fn a_plugin_that_draws_its_own_window_keeps_it() {
    on_each(|folder| {
        let own = "vim.lsp.buf.hover = function() vim.g.own = (vim.g.own or 0) + 1 end";
        let (editors, pane) = editors(folder, own);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window.press(&["K"]).await;
            window.settle().await;
            assert_eq!(window.screen().card(), None);
        });
        assert_eq!(editors.lua(&pane, "vim.g.own"), "1");
    });
}

/// Takes the fix of the word that is wrong, after `wait`.
async fn fixes(window: &mut Window, wait: Duration) {
    window.command("lua Wrong(1, 0, 3)").await;
    window.press(&["j", "K"]).await;
    let wrong = card(window, "all of it", |card| card.parts.len() == 5).await;
    sleep(wait).await;
    let fix = Typed::Fix {
        card: wrong.number,
        fix: 0,
    };
    window.input.send_whole(fix.encode()).await;
}

async fn notes(window: &mut Window, text: &str) {
    sees(window, text, |screen| {
        screen
            .notes()
            .0
            .iter()
            .any(|note| note.says.whole().starts_with(text))
    })
    .await;
}

#[test]
fn a_fix_that_changes_another_file_says_so() {
    let edit = "Offers = function(edit) return { title = 'All', edit = edit } end";
    let command = "Offers = function(edit)
      return { title = 'All', command = 'do', arguments = { edit } }
    end";
    for offers in [edit, command] {
        on_each(|folder| {
            let (editors, pane) = editors(folder, offers);
            fs::write(editors.home.path.join("shop/b.txt"), TEXT).unwrap();
            block_on(async {
                let connection = open(&editors.home).await;
                let mut window = window(&connection, &pane).await;
                fixes(&mut window, Duration::ZERO).await;
                notes(&mut window, "Other files changed too\nb.txt.").await;
            });
            assert_eq!(
                editors.lua(&pane, "vim.fn.getbufline('b.txt', 2)[1]"),
                "good word"
            );
        });
    }
}

#[test]
fn a_fix_says_when_its_server_has_ended() {
    let ends = "Offers = function(edit)
      vim.defer_fn(function()
        vim.lsp.get_clients({ name = 'one' })[1]:stop(true)
      end, 400)
      return { title = 'All', command = 'do', arguments = { edit } }
    end";
    on_each(|folder| {
        let (editors, pane) = editors(folder, ends);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            fixes(&mut window, Duration::from_millis(800)).await;
            notes(&mut window, "The language server of this has ended").await;
        });
    });
}

#[test]
fn the_worst_one_of_a_line_has_the_sign_and_the_setup_of_the_person_wins() {
    for (own, sign) in [
        ("", "E"),
        (
            "vim.diagnostic.config({ severity_sort = { reverse = true } })",
            "I",
        ),
    ] {
        on_each(|folder| {
            let (editors, pane) = editors(folder, own);
            block_on(async {
                let connection = open(&editors.home).await;
                let mut window = window(&connection, &pane).await;
                window.command(THREE).await;
                window.settle().await;
                let rows = window.text();
                assert!(rows[1].starts_with(sign), "{rows:?}");
            });
        });
    }
}

/// The words behind the code, as they come to the app.
#[test]
fn a_line_says_its_worst_fault_and_keeps_it_while_somebody_types() {
    on_each(|folder| {
        let (editors, pane) = editors(folder, "");
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window.command(THREE).await;
            window.settle().await;
            let ends = |window: &Window| window.text()[1].trim_end().ends_with("word   +1 bad");
            assert!(ends(&window), "{:?}", window.text());
            // A server that takes all back for a moment.
            let none = "lua vim.defer_fn(function() \
                vim.diagnostic.set(vim.api.nvim_create_namespace('three'), 0, {}) \
                vim.api.nvim_buf_set_lines(0, -1, -1, false, { 'sent' }) end, 500)";
            window.command(none).await;
            window.press(&["g", "g", "i", "x"]).await;
            let sent = |screen: &Screen| {
                let grid = screen.pane().grid.and_then(|id| screen.grid(id));
                grid.is_some_and(|grid| grid.text().iter().any(|row| row.contains("sent")))
            };
            sees(&mut window, "the server sent it", sent).await;
            assert_eq!(window.screen().mode(), "insert");
            window.settle().await;
            assert!(ends(&window), "{:?}", window.text());
            window.press(&["esc"]).await;
            let is_gone = |screen: &Screen| {
                let grid = screen.pane().grid.and_then(|id| screen.grid(id));
                grid.is_some_and(|grid| !grid.text()[1].contains("+1"))
            };
            sees(&mut window, "no fault", is_gone).await;
        });
        let hints = |more: &[&str]| {
            let call = [&["editor", "hints", &pane], more].concat();
            editors.home.call(&call)["hints"].clone()
        };
        assert_eq!(hints(&[]), true);
        assert_eq!(hints(&["--to", "on"]), true);
        assert_eq!(hints(&[]), false);
    });
}

#[test]
fn thousands_at_one_place_do_not_hold_up_a_key() {
    on_each(|folder| {
        let (editors, pane) = editors(folder, "");
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window
                .command(
                    &THREE
                        .replace("1, 3 do", "1, 3000 do")
                        .replace("severity = n", "severity = 1"),
                )
                .await;
            window.press(&["j", "x"]).await;
            let gone = |screen: &Screen| {
                let own = screen.pane().grid.and_then(|own| screen.grid(own));
                own.is_some_and(|grid| grid.text()[1].contains("2 ad word"))
            };
            let soon =
                tokio::time::timeout(Duration::from_secs(3), sees(&mut window, "the key", gone));
            soon.await.expect("the key waits");
        });
    });
}

#[test]
fn a_key_of_the_person_from_before_kea_opens_the_same_card() {
    on_each(|folder| {
        let (editors, pane) = editors(folder, "vim.keymap.set('n', 'X', vim.lsp.buf.hover)");
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window.press(&["X"]).await;
            card(&mut window, "both answers", |card| card.parts.len() == 2).await;
        });
    });
}
