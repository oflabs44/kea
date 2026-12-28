//! The finer colours of a language: offered once, and nothing comes before a yes. Stand-ins take the place of the
//! network, the plugin, and the `tree-sitter` program.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use kea_nvim::screen::Screen;
use kea_nvim::talk::Offer;

use crate::client::eventually;
use crate::editor::Editors;
use crate::notify::{DOES, list, says as says_in, words};
use crate::streams::{block_on, open};
use crate::talk::{sees, window};
use crate::turns::on_each;
use crate::workers::tab;

/// In place of nvim-treesitter. The parser of C, which Neovim has, takes the name of the one of Rust.
const PLUGIN: &str = r#"
local M, folder = {}, nil
function M.setup(options) folder = options.install_dir end
function M.install(languages)
  assert(#languages == 1 and languages[1] == 'rust')
  vim.fn.mkdir(folder .. '/parser', 'p')
  vim.fn.mkdir(folder .. '/queries/rust', 'p')
  vim.fn.writefile({ '(comment) @comment' }, folder .. '/queries/rust/highlights.scm')
  -- The one of C under another name. It is loaded and not linked, because on macOS nothing links against it.
  local c = vim.api.nvim_get_runtime_file('parser/c.so', false)[1]
  vim.fn.writefile({ '#include <dlfcn.h>', 'const void *tree_sitter_rust(void) {',
    ('  void *c = dlopen("%s", RTLD_NOW);'):format(c),
    '  return ((const void *(*)(void))dlsym(c, "tree_sitter_c"))();', '}' }, folder .. '/rust.c')
  local built = vim.system({ 'cc', '-shared', '-fPIC', folder .. '/rust.c',
    '-o', folder .. '/parser/rust.so' }, { text = true }):wait()
  assert(built.code == 0, built.stderr)
  return { wait = function() return true end }
end
return M
"#;

/// `$HOME/how` says what the network does.
const CURL: &str = r#"#!/bin/sh
echo "$$" >> "$HOME/asked"
case $(cat "$HOME/how") in
  fails) echo 'curl: (6) no network' >&2; exit 6 ;;
  hangs) exec sleep 600 ;;
esac
for last; do :; done
for word; do case $word in https:*) name=$(basename "$word" .tar.gz) ;; esac; done
mkdir -p "$HOME/made/nvim-treesitter-$name/lua/nvim-treesitter"
cp "$HOME/plugin.lua" "$HOME/made/nvim-treesitter-$name/lua/nvim-treesitter/init.lua"
tar -czf "$last" -C "$HOME/made" "nvim-treesitter-$name"
"#;

const FILE: &str = "// one\nfn main() {\n}\n";

fn editors(folder: &Path) -> Editors {
    let editors = Editors::with_setup(folder, Some("vim.o.updatetime = 100\n"));
    let home = &editors.home.path;
    fs::create_dir_all(home.join("bin")).unwrap();
    program(home, "curl", CURL);
    program(home, "tree-sitter", "#!/bin/sh\necho tree-sitter 0.26.1\n");
    fs::write(home.join("plugin.lua"), PLUGIN).unwrap();
    fs::write(home.join("shop/a.rs"), FILE).unwrap();
    fs::write(home.join("other.rs"), FILE).unwrap();
    editors
}

fn program(home: &Path, name: &str, text: &str) {
    let file = home.join("bin").join(name);
    fs::write(&file, text).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
}

fn offered(screen: &Screen) -> Option<u64> {
    let notes = &screen.notes().0;
    notes.iter().find_map(|note| match note.offer {
        Some(Offer::Colours(buffer)) => Some(buffer),
        _ => None,
    })
}

fn says(part: &str) -> impl Fn(&Screen) -> bool {
    move |screen| {
        screen
            .notes()
            .0
            .iter()
            .any(|note| note.says.whole().contains(part))
    }
}

/// The queries come last.
const THERE: &str = "vim.uv.fs_stat(vim.fn.stdpath('data') .. '/colours/queries/rust') ~= nil";
const COLOURS: &str = "vim.treesitter.highlighter.active[vim.api.nvim_get_current_buf()] ~= nil";

#[test]
fn a_yes_gets_the_finer_colours_and_nothing_else_does() {
    on_each(|folder| {
        let editors = editors(folder);
        let home = &editors.home.path;
        let network = |how: &str| fs::write(home.join("how"), how).unwrap();
        let pane = editors.edit("shop/a.rs", &[]);
        let other = editors.edit("other.rs", &[]);
        let indent = editors.lua(&pane, "vim.bo.indentexpr");
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            window.press(&["j"]).await;
            sees(&mut window, "the offer", |s| offered(s).is_some()).await;
            let buffer = offered(window.screen()).unwrap();

            // An agent can only offer them.
            editors.lua(&pane, "vim.api.nvim_echo({ { 'between' } }, true, {})");
            sees(&mut window, "another note", says("between")).await;
            editors.home.call(&["editor", "colours", &pane]);
            let is_last = |s: &Screen| s.notes().0.last().is_some_and(|note| note.offer.is_some());
            sees(&mut window, "the offer again", is_last).await;
            assert!(window.screen().question().is_none());
            assert!(!home.join("asked").exists(), "it asked the network");

            network("fails");
            // The second offer took the place of the first one.
            let offers = list(&editors.home);
            assert_eq!(offers.len(), 1);
            let get = words(&offers[0]);
            assert!(
                get.ends_with(&["--buffer".to_owned(), buffer.to_string()]),
                "{get:?}"
            );
            let agent = tab(&editors.home, DOES);
            let refused = says_in(&editors.home, agent, &get.join(" "));
            assert_eq!(refused["error"]["reason"], "invalid_params");
            let gets = |words: &[&str]| {
                // Neovim can be busy, and then it still does it a moment later.
                eventually("Kea begins to get them", || {
                    let ran = editors.home.kea(words);
                    let says = String::from_utf8_lossy(&ran.stderr);
                    let begins = ["are on their way", "has finer colours already"];
                    ran.status.success() || begins.iter().any(|one| says.contains(one))
                });
            };
            gets(&get.iter().map(|word| &word[..]).collect::<Vec<_>>());
            sees(&mut window, "why", says("\ncurl: (6)")).await;
            network("works");
            // The row of the command panel, which knows no buffer.
            let row = ["editor", "colours", &pane, "--get"];
            gets(&row);
            // Another Neovim and a compiler do it, so it takes longer than a picture.
            eventually("they are there", || editors.lua(&pane, THERE) == "true");
            sees(&mut window, "the end", says("Rust has finer colours now")).await;
            assert!(
                editors
                    .home
                    .fails(&row)
                    .2
                    .contains("has finer colours already")
            );
        });
        // The one of another folder too, and one that opens later. The indent is the one from before.
        fs::write(home.join("shop/later.rs"), FILE).unwrap();
        let later = editors.edit("shop/later.rs", &[]);
        for pane in [&pane, &other, &later] {
            assert_eq!(editors.lua(pane, COLOURS), "true");
            assert_eq!(editors.lua(pane, "vim.bo.indentexpr"), indent);
            assert_eq!(editors.lua(pane, "vim.fn.synID(2, 1, 1) > 0"), "true");
        }
    });
}

#[test]
fn a_server_that_stops_takes_the_download_with_it_and_says_so() {
    on_each(|folder| {
        let mut editors = editors(folder);
        let home = editors.home.path.clone();
        fs::write(home.join("how"), "hangs").unwrap();
        let pane = editors.edit("shop/a.rs", &[]);
        eventually("the file is open", || {
            editors.capture(&pane).to_string().contains("fn main")
        });
        block_on(async {
            let mut window = window(&open(&editors.home).await, &pane).await;
            editors.home.call(&["editor", "colours", &pane, "--get"]);
            sees(&mut window, "the begin", says("Getting the finer")).await;
        });
        let mut asked = String::new();
        eventually("the download begins", || {
            asked = fs::read_to_string(home.join("asked")).unwrap_or_default();
            asked.ends_with('\n')
        });
        editors.kill_server();
        eventually("the download ends", || {
            let there = Command::new("kill").args(["-0", asked.trim()]).output();
            !there.unwrap().status.success()
        });
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        eventually("it says so", || {
            // Neovim can be busy with its start.
            let said = editors.home.kea(&["editor", "messages", &pane]);
            String::from_utf8_lossy(&said.stdout).contains("Rust did not come")
        });

        program(&home, "tree-sitter", "#!/bin/sh\necho tree-sitter 0.25.9\n");
        eventually("it says what is too old", || {
            let out = editors.home.kea(&["editor", "colours", &pane]);
            String::from_utf8_lossy(&out.stderr).contains("need tree-sitter 0.26.1 or newer")
        });
    });
}
