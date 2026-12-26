//! What can follow a half-typed command: a window gets it as data, and Neovim gets each key as before.

use std::path::Path;
use std::time::Duration;

use kea_client::Draws;
use kea_nvim::hints::Hint;
use tokio::time::sleep;

use crate::card::sees;
use crate::editor::Editors;
use crate::pictures::{Window, room};
use crate::streams::{block_on, open};
use crate::turns::on_each;

const INIT: &str = r#"
vim.g.mapleader = ' '
local function map(mode, keys, does, desc)
  vim.keymap.set(mode, keys, does, { desc = desc })
end
map('n', '<leader>ff', 'ione<Esc>', 'Files')
map('n', '<leader>fg', 'itwo<Esc>', 'Words')
map('n', '<leader>f', '<Nop>', 'Find')
map('n', '<leader>w', 'ithree<Esc>')
map('n', '<leader>c', 'ifour<Esc>', 'Comment')
map('n', '<leader>cc', 'ifive<Esc>', 'Line')
map('n', '<leader><C-n>', 'isix<Esc>', 'Next')
map('n', 'gd', 'iseven<Esc>', 'Go there')
map('x', 'gd', '<Esc>', 'Only with a selection')
vim.api.nvim_create_autocmd('LspAttach', { callback = function() map('n', 'gl', 'x', 'Of the server') end })
function Attach() vim.api.nvim_exec_autocmds('LspAttach', { data = { client_id = 99 } }) end
map('o', 'gx', 'l', 'Only after d')
"#;

fn editing(more: &str, test: impl AsyncFn(&mut Window) + Sync) {
    on_each(|folder: &Path| {
        let editors = Editors::with_setup(folder, Some(&format!("{INIT}\n{more}")));
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let own = Some(room((60, 20), (100, 30)));
            let draws = vec![Draws::CommandLine, Draws::Messages];
            let mut window = Window::drawing(&connection, &pane, own, draws).await;
            window.press(&["i", "x", "escape"]).await;
            // It sends the mappings while it rests.
            sleep(Duration::from_millis(400)).await;
            test(&mut window).await;
        });
    });
}

fn find<'a>(hints: &'a [Hint], keys: &str) -> Option<(&'a str, bool)> {
    let hint = hints.iter().find(|hint| hint.keys == keys)?;
    Some((&hint.says, hint.is_quiet))
}

/// Presses these, and gives what can follow.
async fn after(window: &mut Window, keys: &[&str]) -> Vec<Hint> {
    window.press(&["escape", "escape"]).await;
    sees(window, "no hints", |s| s.hints().is_empty()).await;
    window.press(keys).await;
    let what = format!("the hints after {keys:?}");
    sees(window, &what, |s| !s.hints().is_empty()).await;
    window.screen().hints()
}

#[test]
fn each_key_that_can_follow_says_what_it_does_in_this_mode() {
    editing("vim.o.timeout = false", async |window| {
        let leader = after(window, &["space"]).await;
        let rows: Vec<_> = leader
            .iter()
            .map(|h| (&h.keys[..], &h.says[..], h.is_quiet))
            .collect();
        let expected = [
            ("c", "Comment +1", false),
            ("f", "Find +2", false),
            ("w", "ithree<Esc>", true),
            ("ctrl+n", "Next", false),
        ];
        assert_eq!(rows, expected);
        let more = after(window, &["space", "f"]).await;
        assert_eq!(more.len(), 2);
        assert_eq!(find(&more, "g"), Some(("Words", false)));

        // Those of the person win over those of Neovim, and a count and a register change nothing.
        for keys in [&["g"][..], &["2", "g"], &["\"", "a", "3", "g"]] {
            let hints = after(window, keys).await;
            assert_eq!(find(&hints, "d"), Some(("Go there", false)), "{keys:?}");
            assert_eq!(find(&hints, "g"), Some(("First line", false)));
            assert_eq!(find(&hints, "t"), Some(("Next tab", false)));
        }
        let hints = after(window, &["v", "g"]).await;
        assert_eq!(find(&hints, "d"), Some(("Only with a selection", false)));
        let hints = after(window, &["d", "g"]).await;
        assert_eq!(find(&hints, "x"), Some(("Only after d", false)));
        assert_eq!(find(&hints, "d"), None);
        let hints = after(window, &["ctrl+w"]).await;
        assert_eq!(find(&hints, "h j k l"), Some(("Move between panes", false)));
        let hints = after(window, &["i", "ctrl+r"]).await;
        assert_eq!(find(&hints, "+"), Some(("Clipboard", false)));
        for keys in ["z", "[", "]", "\"", "'", "`"] {
            assert!(after(window, &[keys]).await.len() > 5, "{keys}");
        }
    });
}

#[test]
fn neovim_does_with_the_keys_what_it_did_before() {
    editing("vim.o.timeoutlen = 800", async |window| {
        // Neovim gives up on the leader, and then it is only a Space.
        after(window, &["space"]).await;
        sees(window, "the end", |s| s.hints().is_empty()).await;
        // After `g` it still waits, but no mapping counts any more.
        let hints = after(window, &["g"]).await;
        assert_eq!(find(&hints, "d"), Some(("Go there", false)));
        let own = "Where it is defined, in this function";
        sees(window, "only those of Neovim", |s| {
            find(&s.hints(), "d") == Some((own, false))
        })
        .await;
        window.press(&["escape"]).await;

        // The shorter one after the time, the longer one before, a macro, `.`, and a mapping that is new.
        window.press(&["c", "c", "escape", "space", "c"]).await;
        sees(window, "the shorter one", |s| first_row(s) == "four").await;
        window
            .press(&["c", "c", "escape", "space", "c", "c", "."])
            .await;
        sees(window, "the longer one", |s| first_row(s) == "fivfivee").await;
        window
            .press(&["c", "c", "a", " ", "b", " ", "c", "escape", "0"])
            .await;
        window.press(&["q", "a", "d", "w", "q", "@", "a"]).await;
        sees(window, "the macro", |s| first_row(s) == "c").await;
        window.command("nnoremap gb iseven<Esc>").await;
        sleep(Duration::from_millis(400)).await;
        let hints = after(window, &["g"]).await;
        assert_eq!(find(&hints, "b"), Some(("iseven<Esc>", true)));
        // Of another buffer, and of a language server that comes later.
        window
            .command("edit b.txt | nnoremap <buffer> gb x| lua vim.defer_fn(Attach, 500)")
            .await;
        sleep(Duration::from_millis(1000)).await;
        let hints = after(window, &["g"]).await;
        assert_eq!(find(&hints, "b"), Some(("x", true)));
        assert_eq!(find(&hints, "l"), Some(("Of the server", false)));

        // Too short to read: from the first moment only what still works then.
        window.command("set timeoutlen=300").await;
        sleep(Duration::from_millis(400)).await;
        let hints = after(window, &["g"]).await;
        assert_eq!(find(&hints, "d"), Some((own, false)));
        window.press(&["escape", "space"]).await;
        sees(window, "the leader", |s| s.foot().keys == "<20>").await;
        assert_eq!(window.screen().hints(), []);
    });
}

#[test]
fn one_line_of_the_setup_turns_them_off() {
    let own = "vim.api.nvim_del_augroup_by_name('kea_hints')";
    editing(own, async |window| {
        window.press(&["g"]).await;
        sees(window, "the keys", |s| s.foot().keys == "g").await;
        window.settle().await;
        assert_eq!(window.screen().hints(), []);
    });
}

fn first_row(screen: &kea_nvim::screen::Screen) -> String {
    let own = screen.pane().grid.and_then(|own| screen.grid(own));
    let row = own.and_then(|grid| grid.text().into_iter().next());
    let row = row.unwrap_or_default();
    row.trim()
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ')
        .to_owned()
}
