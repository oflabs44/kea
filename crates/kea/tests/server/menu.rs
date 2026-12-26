//! The menu of a completion: when it comes, what a window gets of it, and what others see.

use std::fs;
use std::path::Path;

use kea_client::Draws;
use kea_nvim::card::Part;
use kea_nvim::input::Input as Typed;
use kea_nvim::menu::Menu;
use kea_nvim::screen::Screen;

use crate::card::sees;
use crate::editor::Editors;
use crate::pictures::{Window, room};
use crate::streams::{block_on, open};
use crate::turns::on_each;

/// A language server that names more signs than one wants, and gives the same rows everywhere. `Many` adds more of them, and `Delay` is how slow it is.
const INIT: &str = r#"
Many = 0
Delay = 10
local function rows()
  local all = {
    { label = 'count', kind = 3, sortText = '1', labelDetails = { description = 'shop' } },
    { label = 'cost', kind = 5, sortText = '1', tags = { 1 } },
    { label = 'crayon', kind = 6, sortText = '0', detail = vim.NIL, labelDetails = vim.NIL, deprecated = vim.NIL },
    { label = 'code', kind = 15, sortText = '2', insertTextFormat = 2, insertText = 'code(${1:a})' },
  }
  for nth = 1, Many do
    all[#all + 1] = { label = ('c%05d'):format(nth), kind = 6, sortText = '3' }
  end
  return all
end
vim.api.nvim_create_autocmd('FileType', { pattern = 'lua', callback = function()
  vim.lsp.start({ name = 'one', root_dir = vim.fn.getcwd(), cmd = function()
    local id = 0
    return {
      request = function(method, params, callback)
        id = id + 1
        local this, result = id, vim.NIL
        if method == 'initialize' then
          local signs = { '.', ':', '(', ',', ' ', '"', '/' }
          result = { capabilities = { completionProvider = { triggerCharacters = signs, resolveProvider = true } } }
        elseif method == 'textDocument/completion' then
          result = rows()
        elseif method == 'completionItem/resolve' then
          result = vim.tbl_extend('force', params, { detail = 'function ' .. params.label .. '()', documentation = 'About ' .. params.label })
        end
        vim.defer_fn(function() callback(nil, result, this) end, Delay)
        return true, this
      end,
      notify = function() return true end,
      is_closing = function() return false end,
      terminate = function() end,
    }
  end })
end })
"#;

/// Runs this in both Neovims, in Insert mode in an empty line, with a window that draws the menu.
fn typing(own: &str, test: impl AsyncFn(&Editors, &str, &mut Window) + Sync) {
    on_each(|folder: &Path| {
        let editors = Editors::with_setup(folder, Some(&format!("{INIT}\n{own}")));
        fs::write(editors.home.path.join("shop/a.lua"), "first = 1\n\n").unwrap();
        let pane = editors.edit("shop/a.lua", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let own = Some(room((60, 20), (100, 30)));
            let mut window = Window::drawing(
                &connection,
                &pane,
                own,
                vec![Draws::CommandLine, Draws::Messages],
            )
            .await;
            window.press(&["j", "i"]).await;
            sees(&mut window, "Insert mode", |s| s.mode() == "insert").await;
            window.settle().await;
            test(&editors, &pane, &mut window).await;
        });
    });
}

async fn types(window: &mut Window, text: &str) {
    let keys: Vec<_> = text.chars().map(String::from).collect();
    let keys = keys
        .iter()
        .map(|key| if key == " " { "space" } else { key });
    window.press(&keys.collect::<Vec<_>>()).await;
}

async fn menu(window: &mut Window, what: &str, so: impl Fn(&Menu) -> bool) -> Menu {
    sees(window, what, |s| s.menu().is_some_and(|menu| so(&menu))).await;
    window.screen().menu().unwrap()
}

fn line(screen: &Screen) -> String {
    let own = screen.pane().grid.and_then(|own| screen.grid(own));
    let row = own.and_then(|grid| grid.text().into_iter().nth(screen.cursor().row));
    row.unwrap_or_default().trim_end().to_owned()
}

#[test]
fn it_comes_with_a_letter_or_a_sign_that_means_something_and_never_else() {
    typing("", async |_, _, window| {
        for text in ["f(", "f(1,", "f(1, ", "x = 12", "-- co", "\"co"] {
            types(window, text).await;
            sees(window, text, |s| line(s).ends_with(text.trim_end())).await;
            window.settle().await;
            // A word before the last sign can have one.
            let menu = window.screen().menu();
            assert_eq!(menu, None, "after {text:?}");
            window.press(&["escape", "S"]).await;
        }
        types(window, "f.").await;
        let first = menu(window, "after a dot", |menu| menu.all == 4).await;
        assert_eq!((first.chosen, &first.typed[..]), (None, ""));
        types(window, "co").await;
        let more = menu(window, "two letters", |menu| menu.typed == "co").await;
        assert_eq!((more.row, more.col), (first.row, first.col));
        // `crayon` was the first one of the server, and the others fit better now.
        let rows: Vec<_> = more.rows.iter().map(|row| &row.text[..]).collect();
        assert_eq!(rows, ["count", "code", "cost", "crayon"]);
        window.press(&["ctrl+n"]).await;
        let chosen = menu(window, "the first one", |menu| menu.chosen == Some(0)).await;
        assert_eq!(chosen.typed, "co");
        window.press(&["ctrl+p"]).await;
        menu(window, "none", |menu| menu.chosen.is_none()).await;
        window.press(&["enter"]).await;
        sees(window, "Enter takes nothing", |s| s.menu().is_none()).await;
        types(window, "c").await;
        menu(window, "after a letter", |menu| menu.all >= 3).await;
        // A function that a new Neovim calls old tells the person so.
        assert_eq!(window.screen().notes().0, []);
    });
}

#[test]
fn a_window_gets_each_row_and_later_what_is_known_about_the_chosen_one() {
    typing("", async |editors, pane, window| {
        types(window, "c").await;
        let first = menu(window, "the rows", |menu| menu.all == 4).await;
        let rows = first.rows.iter();
        let rows: Vec<_> = rows
            .map(|row| (&row.text[..], &row.kind[..], &row.from[..], row.is_old))
            .collect();
        let wanted = [
            ("crayon", "Variable", "", false),
            ("count", "Function", "shop", false),
            ("code", "Snippet", "", false),
            ("cost", "Field", "", true),
        ];
        assert_eq!(rows, wanted);
        let seen = editors.home.call(&["capture", pane, "--layers"]);
        let layers = seen["layers"]["layers"].as_array().unwrap();
        let layer = layers.iter().find(|layer| layer["kind"] == "menu").unwrap();
        assert_eq!(layer["screen"][1], "count Function shop");
        window.press(&["ctrl+n", "ctrl+n"]).await;
        let known = |menu: &Menu| {
            let says = menu.about.iter().map(Part::plain).collect::<String>();
            says.contains("function count()") && says.contains("About count")
        };
        let second = menu(window, "the text", known).await;
        assert_eq!((second.chosen, &second.typed[..]), (Some(1), "c"));
        // The third one is taken by a click, and one that is not there any more by none.
        let choose = |nth, text: &str| Typed::Choose {
            nth,
            text: text.to_owned(),
        };
        window.input.send_whole(choose(2, "gone").encode()).await;
        window.settle().await;
        assert!(window.screen().menu().is_some());
        window.input.send_whole(choose(2, "code").encode()).await;
        sees(window, "the snippet", |s| line(s).ends_with("code(a)")).await;
        assert_eq!(window.screen().menu(), None);
    });
}

#[test]
fn of_ten_thousand_rows_the_best_are_there_and_a_letter_brings_others() {
    typing("Many = 10000", async |_, _, window| {
        types(window, "c").await;
        let first = menu(window, "the rows", |menu| menu.all == 100).await;
        assert_eq!((first.before, first.rows.len()), (0, 50));
        window.press(&["ctrl+p"]).await;
        let last = menu(window, "the last one", |menu| menu.chosen == Some(99)).await;
        assert_eq!((last.before, last.rows.len()), (50, 50));
        window.press(&["ctrl+n"]).await;
        menu(window, "none", |menu| menu.chosen.is_none()).await;
        // None of those 100 has it.
        types(window, "9").await;
        let more = menu(window, "others", |menu| menu.typed == "c9").await;
        assert_eq!(more.rows[0].text, "c00009");
    });
}

#[test]
fn a_list_that_somebody_asks_for_stays_and_an_own_setup_wins() {
    let own = "vim.keymap.set('i', '<F5>', function() vim.fn.complete(1, { 'come', 'cold' }) end)
        vim.api.nvim_create_autocmd('LspAttach', { callback = function(event)
          if not Own then return end
          vim.lsp.completion.enable(true, event.data.client_id, event.buf, {
            convert = function(item) return { abbr = 'own ' .. item.label } end })
        end })";
    typing(own, async |_, _, window| {
        types(window, "c").await;
        menu(window, "the rows of the server", |menu| menu.all == 4).await;
        window.press(&["f5"]).await;
        menu(window, "the own rows", |menu| menu.all == 2).await;
        types(window, "o").await;
        let own = menu(window, "one more letter", |menu| menu.typed == "co").await;
        let rows: Vec<_> = own.rows.iter().map(|row| &row.text[..]).collect();
        assert_eq!(rows, ["come", "cold"]);
    });
    typing(&format!("Own = true {own}"), async |_, _, window| {
        types(window, "c").await;
        menu(window, "its rows", |menu| {
            menu.rows[0].text.starts_with("own ")
        })
        .await;
    });
}

#[test]
fn the_words_of_the_file_are_there_too() {
    typing("", async |_, _, window| {
        // The server knows no name with an `f`.
        types(window, "f").await;
        menu(window, "a word of the file", |menu| menu.all == 1).await;
        window.press(&["ctrl+n", "escape"]).await;
        sees(window, "the word", |s| line(s).ends_with("first")).await;
        window
            .press(&["S", "-", "-", "space", "f", "ctrl+n", "ctrl+n"])
            .await;
        sees(window, "in a comment", |s| line(s).ends_with("-- first")).await;
    });
}

#[test]
fn after_a_sign_no_words_come_while_a_server_is_slow() {
    typing("Delay = 700", async |_, _, window| {
        // The words of the file are there with a letter, and the server has not started yet.
        types(window, "f").await;
        menu(window, "a word", |menu| menu.all == 1).await;
        types(window, ".").await;
        sees(window, "the dot", |s| line(s).ends_with("f.")).await;
        window.settle().await;
        assert_eq!(window.screen().menu(), None);
    });
}
