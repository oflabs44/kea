//! `:split`, `:tabnew`, `:close`, `:help`, `:terminal`, and the keys of `Ctrl+W`: what a person types in an editor acts on
//! the panes and tabs of Kea.

use std::path::Path;
use std::time::Duration;

use kea_client::{Goes, Look};
use kea_protocol::state::{Axis, Content, Layout, Life, Pane, PaneId, Project, Tab};
use serde_json::json;
use tokio::time::timeout;

use crate::client::{LIMIT, eventually};
use crate::editor::{Editors, neovims, rows};
use crate::pictures::{Window, room};
use crate::remote::Near;
use crate::streams::{block_on, open};
use crate::turns::on_each;

/// Mappings of a person, and a plugin that opens a window by itself.
const INIT: &str = "
vim.o.splitright = true
vim.o.splitbelow = true
vim.keymap.set('n', 'V', '<Cmd>Kea vsplit b.txt<CR>')
vim.keymap.set('n', 'H', '<C-w>h')
vim.keymap.set('n', 'L', function() vim.cmd.wincmd('l') end)
vim.keymap.set('n', 'P', function()
  vim.cmd('topleft vsplit')
  vim.api.nvim_win_set_buf(0, vim.api.nvim_create_buf(false, true))
  vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'plugin' })
end)
vim.keymap.set('n', 'K', '<Cmd>help motion.txt<CR>')
vim.api.nvim_create_autocmd('FileType', { pattern = 'help', command = 'setlocal list' })
vim.keymap.set('n', 'M', '<Cmd>Kea terminal<CR>')
-- A terminal as many plugins have it: it opens, hides, and comes back, and gets text by its channel.
vim.o.shell = '/bin/sh'
local buf, win, job
vim.keymap.set('n', 'T', function()
  if win and vim.api.nvim_win_is_valid(win) then
    vim.api.nvim_win_close(win, true)
    return
  end
  vim.cmd('botright 10split')
  win = vim.api.nvim_get_current_win()
  if buf then
    vim.api.nvim_win_set_buf(win, buf)
  else
    vim.cmd.terminal()
    buf, job = vim.api.nvim_get_current_buf(), vim.bo.channel
  end
end)
vim.keymap.set('n', 'S', function() vim.fn.chansend(job, 'echo sent-$((40+2))\\n') end)
";

/// An editor with `a.txt`, alone in its tab.
fn alone(folder: &Path) -> Editors {
    let editors = Editors::with_setup(folder, Some(INIT));
    editors.edit("shop/a.txt", &["--line", "50"]);
    editors.home.call(&["pane", "close", &editors.first]);
    editors
}

fn project(editors: &Editors) -> Project {
    editors.home.client().state().projects[0].clone()
}

fn focus(tab: &Tab) -> PaneId {
    tab.focus
        .unwrap_or_else(|| super::panes(&tab.layout, None)[0].id)
}

/// A layout in one line: the names of the files, `sh` for a terminal, and `*` after the pane with the keys.
fn drawn(layout: &Layout, focus: PaneId) -> String {
    match layout {
        Layout::Pane(pane) => {
            let what = match &pane.content {
                Content::Editor(editor) => {
                    let file = format!("{:?}", editor.file);
                    let name = file.split('"').nth(1).unwrap_or_default();
                    let name = name.rsplit('/').next().unwrap();
                    name.trim_end_matches(".txt").to_owned()
                }
                Content::Terminal(_) => "sh".to_owned(),
                _ => "empty".to_owned(),
            };
            format!("{what}{}", if pane.id == focus { "*" } else { "" })
        }
        Layout::Split { axis, parts } => {
            let parts: Vec<_> = parts
                .iter()
                .map(|part| drawn(&part.layout, focus))
                .collect();
            let between = if *axis == Axis::Row { " | " } else { " / " };
            format!("({})", parts.join(between))
        }
    }
}

fn tabs(editors: &Editors) -> Vec<String> {
    let tabs = project(editors).tabs;
    tabs.iter()
        .map(|tab| drawn(&tab.layout, focus(tab)))
        .collect()
}

/// Types into the pane that has the keys of a tab. A text that begins with `:` gets its Enter.
fn types(editors: &Editors, tab: usize, typed: &str) {
    let pane = focus(&project(editors).tabs[tab]).0.to_string();
    match typed.strip_prefix("^W") {
        Some(keys) => {
            let keys: Vec<_> = keys.chars().map(String::from).collect();
            let keys = keys.iter().map(String::as_str);
            editors.press(&pane, &[vec!["ctrl+w"], keys.collect()].concat());
        }
        None => {
            editors.type_text(&pane, typed);
            if typed.starts_with(':') {
                editors.press(&pane, &["enter"]);
            }
        }
    }
}

fn becomes(editors: &Editors, typed: &str, wanted: &[&str]) {
    let mut now = Vec::new();
    let what = |now: &[String]| format!("{typed}: {wanted:?}, but {now:?}");
    let until = std::time::Instant::now() + LIMIT;
    while now != wanted {
        if std::time::Instant::now() > until {
            let pane = focus(&project(editors).tabs[0]).0.to_string();
            let said = editors.home.call(&["editor", "messages", &pane]);
            panic!("{}\n{said}", what(&now));
        }
        std::thread::sleep(Duration::from_millis(10));
        now = tabs(editors);
    }
}

#[test]
fn what_a_person_types_acts_on_the_panes_and_tabs_of_kea() {
    for folder in neovims() {
        let editors = alone(&folder);
        for (typed, wanted) in [
            (":vsplit", "(a | a*)"),
            ("^Wh", "(a* | a)"),
            (":split b.txt", "((a / b*) | a)"),
            ("^Wk", "((a* / b) | a)"),
            ("^Wx", "((b / a*) | a)"),
            ("^Wl", "((b / a) | a*)"),
            ("^Wp", "((b / a*) | a)"),
            ("^Wt", "((b* / a) | a)"),
            ("^Ww", "((b / a*) | a)"),
            ("^WW", "((b* / a) | a)"),
            ("^Wb", "((b / a) | a*)"),
            ("^WH", "(a* | (b / a))"),
            ("^WK", "(a* / b / a)"),
            ("2^Wj", "(a / b / a*)"),
            (":close", "(a / b*)"),
            (":leftabove vnew", "(a / (* | b))"),
            ("^Wq", "(a / b*)"),
            ("^Wn", "(a / b / *)"),
            ("^Wc", "(a / b*)"),
            // A mapping of the person: with `:Kea`, one that may not be mapped again, and one in Lua.
            ("V", "(a / (b | b*))"),
            ("H", "(a / (b* | b))"),
            ("L", "(a / (b | b*))"),
            ("^Wo", "b*"),
            ("^Ws", "(b / b*)"),
            (":only", "b*"),
        ] {
            match typed.strip_prefix('2') {
                Some(keys) => {
                    types(&editors, 0, "2");
                    types(&editors, 0, keys);
                }
                None => types(&editors, 0, typed),
            }
            becomes(&editors, typed, &[wanted]);
        }

        // The same file at the same place, and then each has its own.
        types(&editors, 0, ":edit a.txt");
        becomes(&editors, ":edit", &["a*"]);
        types(&editors, 0, "50Gzt");
        let old = focus(&project(&editors).tabs[0]).0.to_string();
        types(&editors, 0, ":vsplit");
        becomes(&editors, ":vsplit", &["(a | a*)"]);
        let new = focus(&project(&editors).tabs[0]).0.to_string();
        let shows = |pane: &str| {
            let shown = editors.home.call(&["editor", "show", pane])["editor"].clone();
            (
                shown["cursor"]["line"].clone(),
                rows(&editors.capture(pane))[0].to_owned(),
            )
        };
        eventually("both show the same", || shows(&old) == shows(&new));
        assert_eq!(shows(&new).0, 50);
        types(&editors, 0, "gg");
        eventually("the new one moved alone", || {
            shows(&new).0 == 1 && shows(&old).0 == 50
        });

        // Sizes, with a room that Neovim knows.
        let share = |at: usize| match &project(&editors).tabs[0].layout {
            Layout::Split { parts, .. } => parts[at].share,
            Layout::Pane(_) => 0,
        };
        types(&editors, 0, "9");
        types(&editors, 0, "^W>");
        eventually("it is wider", || share(1) > 5000);
        types(&editors, 0, "^W=");
        eventually("both are the same", || share(1) == 5000);
        types(&editors, 0, "^W|");
        eventually("it is as wide as it can be", || share(0) == 100);
        types(&editors, 0, ":split");
        types(&editors, 0, "^Wt");
        eventually("the narrow one has the keys", || {
            focus(&project(&editors).tabs[0]).0.to_string() == old
        });
        // It shares its column with nobody, so its own share cannot be halved.
        editors.home.call(&["pane", "set-size", &old, "9", "30"]);
        types(&editors, 0, ":vsplit");
        eventually("it says why", || {
            let said = editors.home.call(&["editor", "messages", &old]).to_string();
            said.contains("There is no room for another pane here.")
        });
        // In Insert mode, it is Neovim's own.
        types(&editors, 0, "^Wb");
        types(&editors, 0, ":enew");
        let pane = focus(&project(&editors).tabs[0]).0.to_string();
        editors.press(
            &pane,
            &["i", "a", "b", "space", "c", "ctrl+w", "h", "escape"],
        );
        assert_eq!(
            editors.lua(&pane, "vim.api.nvim_get_current_line()"),
            "ab h"
        );
    }
}

pub const LOOK: Look = Look {
    text: [0; 3],
    background: [255; 3],
    cursor: [0; 3],
    palette: [[0; 3]; 16],
    light: true,
};

#[test]
fn tabs_and_the_window_follow_what_a_person_types() {
    for folder in neovims() {
        let editors = alone(&folder);
        block_on(async {
            let window = open(&editors.home).await;
            window.looks(LOOK);
            let mut shows = window.shows();
            // An answer comes after the look got there.
            window.commands().await.unwrap();
            let mut at = 0;
            for (typed, wanted, tab) in [
                (":tabnew b.txt", &["a*", "b*"][..], 1),
                (":tab split", &["a*", "b*", "b*"], 2),
                ("gt", &["a*", "b*", "b*"], 0),
                ("gT", &["a*", "b*", "b*"], 2),
                (":tabnext 2", &["a*", "b*", "b*"], 1),
                (":tabfirst", &["a*", "b*", "b*"], 0),
                (":tablast", &["a*", "b*", "b*"], 2),
                (":vsplit a.txt", &["a*", "b*", "(b | a*)"], 2),
                (":tabprevious", &["a*", "b*", "(b | a*)"], 1),
            ] {
                types(&editors, at, typed);
                becomes(&editors, typed, wanted);
                if tab != at {
                    let shown = timeout(LIMIT, shows.changed()).await;
                    shown.expect(typed).unwrap();
                    let shown = shows.borrow_and_update().clone();
                    let tab = Goes::Tab(project(&editors).tabs[tab].id);
                    assert_eq!(shown, Some(tab), "{typed}");
                }
                at = tab;
            }
            types(&editors, at, ":tabclose");
            becomes(&editors, ":tabclose", &["a*", "(b | a*)"]);

            // Of two windows, only the one that typed goes there.
            let other = open(&editors.home).await;
            other.looks(LOOK);
            let mut other_shows = other.shows();
            let pane = focus(&project(&editors).tabs[0]).0.to_string();
            let own = Some(room((60, 20), (120, 20)));
            let mut typing = Window::attach(&other, &pane, own).await;
            typing.press(&["g", "t"]).await;
            let shown = timeout(LIMIT, other_shows.changed()).await;
            shown.expect("the other window goes").unwrap();
            let shown = other_shows.borrow_and_update().clone();
            assert_eq!(shown, Some(Goes::Tab(project(&editors).tabs[1].id)));
            window.commands().await.unwrap();
            assert!(!shows.has_changed().unwrap(), "the first one stays");
        });
    }
}

#[test]
fn help_and_a_terminal_are_panes_and_the_window_of_a_plugin_is_not() {
    for folder in neovims() {
        let editors = alone(&folder);
        // Help is a page to read, and code is not. An own command for the file type wins.
        let looks = |typed: &str| {
            let pane = focus(&project(&editors).tabs[0]).0.to_string();
            let options =
                "vim.inspect({ vim.wo.number, vim.wo.cursorline, vim.wo.signcolumn, vim.wo.list })";
            let is_help = editors.home.client().state().projects[0].tabs[0].clone();
            let is_help = super::panes(&is_help.layout, None).iter().any(|shown| {
                shown.id.0.to_string() == pane
                    && matches!(&shown.content, Content::Editor(editor) if editor.help)
            });
            (typed.to_owned(), editors.lua(&pane, options), is_help)
        };
        let code = r#"{ true, true, "yes", false }"#;
        assert_eq!(looks("code"), ("code".into(), code.into(), false));
        for typed in [":help motion.txt", ":help undo.txt"] {
            types(&editors, 0, typed);
            let page = if typed.contains("motion") {
                "(a | motion*)"
            } else {
                "(a | undo*)"
            };
            becomes(&editors, typed, &[page]);
            let page = r#"{ false, false, "no", true }"#;
            assert_eq!(looks(typed), (typed.into(), page.into(), true));
        }
        types(&editors, 0, ":edit b.txt");
        becomes(&editors, ":edit", &["(a | b*)"]);
        assert_eq!(looks("code"), ("code".into(), code.into(), false));
        types(&editors, 0, ":q");
        becomes(&editors, ":q", &["a*"]);
        for (typed, wanted) in [
            (":help", "(a | help*)"),
            // It is used again.
            (":help motion.txt", "(a | motion*)"),
            ("^Wh", "(a* | motion)"),
            (":help undo.txt", "(a | undo*)"),
            ("^Wq", "a*"),
            ("K", "(a | motion*)"),
            (":q", "a*"),
        ] {
            types(&editors, 0, typed);
            becomes(&editors, typed, &[wanted]);
        }
        let file = focus(&project(&editors).tabs[0]).0.to_string();
        // Another tab gets its own, as in Neovim.
        types(&editors, 0, ":help");
        becomes(&editors, ":help", &["(a | help*)"]);
        types(&editors, 0, ":tabnew b.txt");
        becomes(&editors, ":tabnew", &["(a | help*)", "b*"]);
        types(&editors, 1, ":help motion.txt");
        becomes(&editors, ":help", &["(a | motion*)", "(b | motion*)"]);
        types(&editors, 1, ":tabclose");
        types(&editors, 0, ":q");
        becomes(&editors, ":q", &["a*"]);

        // A window that a plugin opens stays in its pane, and the keys go there first.
        types(&editors, 0, ":vsplit b.txt");
        becomes(&editors, ":vsplit", &["(a | b*)"]);
        let pane = focus(&project(&editors).tabs[0]).0.to_string();
        let first = || rows(&editors.capture(&pane))[0].to_owned();
        types(&editors, 0, "P");
        eventually("the plugin is there", || first().contains("plugin"));
        assert_eq!(tabs(&editors).len(), 1);
        types(&editors, 0, "^Wl");
        eventually("the file is there", || first().contains("other"));
        types(&editors, 0, "^Wh");
        eventually("and the plugin again", || first().contains("plugin"));
        types(&editors, 0, "^Wh");
        eventually("then the next pane", || {
            focus(&project(&editors).tabs[0]).0.to_string() == file
        });
        types(&editors, 0, ":only");
        becomes(&editors, ":only", &["a*"]);

        // The terminal of a plugin is its own.
        types(&editors, 0, "T");
        types(&editors, 0, "S");
        let has = |text: &str| rows(&editors.capture(&file)).join("\n").contains(text);
        eventually("the shell got it", || has("sent-42"));
        types(&editors, 0, "T");
        eventually("it is hidden", || has("line 50"));
        types(&editors, 0, "T");
        eventually("it is back", || has("sent-42"));
        types(&editors, 0, "T");
        becomes(&editors, "T", &["a*"]);

        // A shell, also from a mapping, and a program.
        types(&editors, 0, ":terminal");
        becomes(&editors, ":terminal", &["(a / sh*)"]);
        editors.home.call(&["pane", "focus", &file]);
        types(&editors, 0, "M");
        becomes(&editors, "M", &["(a / sh* / sh)"]);
        editors.home.call(&["pane", "focus", &file]);
        types(&editors, 0, ":vert terminal echo from $((40+2)); pwd; cat");
        becomes(&editors, ":terminal cat", &["((a | sh*) / sh / sh)"]);
        let pane = focus(&project(&editors).tabs[0]).0.to_string();
        eventually("it runs in the folder of the editor", || {
            let screen = rows(&editors.capture(&pane)).join("\n");
            screen.contains("from 42") && screen.contains("/shop")
        });
        // `:only` never takes a terminal.
        editors.home.call(&["pane", "focus", &file]);
        types(&editors, 0, ":only");
        types(&editors, 0, ":split");
        becomes(&editors, ":only", &["(((a / a*) | sh) / sh / sh)"]);
    }
}

#[test]
fn no_way_to_close_loses_text_or_a_program() {
    for folder in neovims() {
        let editors = alone(&folder);
        let a = focus(&project(&editors).tabs[0]).0.to_string();
        editors
            .home
            .call(&["pane", "split", &a, "down", "--", "sleep", "1000"]);
        // An editor of another Neovim, with text of its own.
        std::fs::create_dir(editors.home.path.join("far")).unwrap();
        std::fs::write(editors.home.path.join("far/f.txt"), "far\n").unwrap();
        let far = editors.home.call(&["edit", &a, "far/f.txt"])["pane"].to_string();
        editors.press(&far, &["i", "F", "A", "R", "escape"]);
        editors.home.call(&["pane", "focus", &a]);
        types(&editors, 0, ":vsplit b.txt");
        becomes(&editors, ":vsplit", &["((a | b* | f) / sh)"]);
        let b = focus(&project(&editors).tabs[0]).0.to_string();
        editors.press(&b, &["i", "x", "escape"]);
        let refused = |pane: &str| {
            let said = || editors.home.call(&["editor", "messages", pane]).to_string();
            eventually("nobody is there to ask", || said().contains("E37"));
            editors.type_text(pane, ":messages clear");
            editors.press(pane, &["enter"]);
        };
        // With and without `!`, because in Neovim that never drops text here.
        for typed in [":close", ":close!", ":tabclose", ":tabclose!", "^Wc"] {
            types(&editors, 0, typed);
            refused(&b);
        }
        editors.home.call(&["pane", "focus", &a]);
        for typed in [":only", ":only!", "^Wo"] {
            types(&editors, 0, typed);
            refused(&a);
        }
        becomes(&editors, "all of them", &["((a* | b | f) / sh)"]);
        editors.press(&b, &["u"]);
        types(&editors, 0, ":only");
        becomes(&editors, ":only", &["(a* / sh)"]);
        // The text of the other Neovim is hidden, and still there.
        let hidden: Vec<_> = project(&editors)
            .hidden
            .iter()
            .map(|h| h.pane.id.0.to_string())
            .collect();
        assert_eq!(hidden, std::slice::from_ref(&far));
        assert!(
            editors
                .home
                .call(&["editor", "read", &far])
                .to_string()
                .contains("FARfar")
        );
        types(&editors, 0, ":tabnew b.txt");
        becomes(&editors, ":tabnew", &["(a* / sh)", "b*"]);
        // Neovim would count the windows of both tabs, or close those of the other one.
        let b = focus(&project(&editors).tabs[1]).0.to_string();
        for typed in [
            ":1close",
            ":1quit",
            ":1only",
            ":only | echo",
            ":echo | only",
        ] {
            types(&editors, 1, ":messages clear");
            types(&editors, 1, typed);
            eventually(typed, || {
                let said = editors.home.call(&["editor", "messages", &b]).to_string();
                said.contains("Kea")
            });
            assert_eq!(tabs(&editors), ["(a* / sh)", "b*"], "{typed}");
        }
        types(&editors, 0, ":tabclose");
        becomes(&editors, ":tabclose", &["b*"]);
        let runs = |pane: &Pane| matches!(&pane.content, Content::Terminal(t) if matches!(t.state, Life::Running { .. }));
        assert!(
            project(&editors)
                .hidden
                .iter()
                .any(|hidden| runs(&hidden.pane))
        );
    }
}

/// Each key comes at once, and so before the window can know of another pane.
#[test]
fn what_a_person_types_ahead_goes_to_the_pane_where_they_went() {
    const TYPED: [&str; 7] = ["g", "g", "i", "N", "E", "W", "escape"];
    let cases: [(&[&str], &[&str], usize, &str); 7] = [
        (&["ctrl+w", "h"], &["((a* | b | f) / sh)"], 0, "NEWline 1"),
        (
            &["ctrl+w", "h", "ctrl+w", "l"],
            &["((a | b* | f) / sh)"],
            1,
            "NEWother",
        ),
        (&["ctrl+w", "l"], &["((a | b | f*) / sh)"], 2, "NEWfar"),
        (&["ctrl+w", "j"], &["((a | b | f) / sh*)"], 3, "ggiNEW"),
        (&["ctrl+w", "n"], &["((a | (b / *) | f) / sh)"], 2, "NEW"),
        (&["H"], &["((a* | b | f) / sh)"], 0, "NEWline 1"),
        (
            &[":", "t", "a", "b", "e", "enter"],
            &["((a | b* | f) / sh)", "*"],
            4,
            "NEW",
        ),
    ];
    on_each(|folder| {
        for (keys, wanted, at, text) in &cases {
            let editors = alone(folder);
            let a = focus(&project(&editors).tabs[0]).0.to_string();
            editors
                .home
                .call(&["pane", "split", &a, "down", "--", "cat"]);
            types(&editors, 0, ":vsplit b.txt");
            becomes(&editors, ":vsplit", &["((a | b*) / sh)"]);
            let b = focus(&project(&editors).tabs[0]).0.to_string();
            std::fs::create_dir(editors.home.path.join("far")).unwrap();
            std::fs::write(editors.home.path.join("far/f.txt"), "far\n").unwrap();
            editors.home.call(&["edit", &b, "far/f.txt"]);
            editors.home.call(&["pane", "focus", &b]);
            block_on(async {
                let connection = open(&editors.home).await;
                let own = Some(room((60, 20), (120, 20)));
                let mut left = Window::attach(&connection, &a, own).await;
                let mut window = Window::attach(&connection, &b, own).await;
                for key in keys.iter().chain(&TYPED) {
                    window.press(&[key]).await;
                }
                window.settle().await;
                becomes(&editors, &keys.join(" "), wanted);
                let shown = || {
                    let tabs = project(&editors).tabs;
                    let panes = tabs.iter().flat_map(|tab| super::panes(&tab.layout, None));
                    let pane = panes.map(|pane| pane.id.0.to_string()).nth(*at).unwrap();
                    rows(&editors.capture(&pane))[0].to_owned()
                };
                eventually(&keys.join(" "), || shown().contains(text));
                // Now the person clicks another pane, and is there.
                editors.home.call(&["pane", "focus", &a]);
                left.press(&[]).await;
                left.press(&["g", "g", "i", "X", "escape"]).await;
                left.settle().await;
                eventually("the pane that they clicked", || {
                    rows(&editors.capture(&a))[0].contains("X")
                });
            });
        }
    });
}

/// The rest of it would run before Kea is in the other pane.
#[test]
fn a_macro_ends_where_it_would_change_the_panes() {
    on_each(|folder| {
        let editors = alone(folder);
        types(&editors, 0, ":vsplit b.txt");
        becomes(&editors, ":vsplit", &["(a | b*)"]);
        let b = focus(&project(&editors).tabs[0]).0.to_string();
        for keys in ["\\<C-w>hx", "Hx", "gtx"] {
            types(&editors, 0, ":messages clear");
            types(&editors, 0, &format!(":let @q = \"{keys}\""));
            types(&editors, 0, "@q");
            eventually(keys, || {
                let said = editors.home.call(&["editor", "messages", &b]).to_string();
                said.contains("A macro cannot change the panes of Kea.")
            });
            assert_eq!(editors.lua(&b, "vim.api.nvim_get_current_line()"), "other");
            assert_eq!(tabs(&editors), ["(a | b*)"]);
        }
    });
}

/// Each editor pane of the first tab, with the size that a window of 200 by 60 gives it.
fn sizes(layout: &Layout, area: (f32, f32), all: &mut Vec<(String, u16, u16)>) {
    match layout {
        Layout::Pane(pane) => {
            all.push((
                pane.id.0.to_string(),
                area.0.max(1.0) as u16,
                area.1.max(1.0) as u16,
            ));
        }
        Layout::Split { axis, parts } => {
            for part in parts {
                let share = f32::from(part.share) / 10_000.0;
                let area = match axis {
                    Axis::Row => (area.0 * share, area.1),
                    Axis::Column => (area.0, area.1 * share),
                };
                sizes(&part.layout, area, all);
            }
        }
    }
}

#[test]
fn after_many_commands_the_panes_and_the_windows_of_neovim_agree() {
    const WORDS: [&str; 20] = [
        ":split",
        ":vsplit b.txt",
        "^Wv",
        "^Wh",
        "^Wj",
        "^Wk",
        "^Wl",
        "^Ww",
        "^Wx",
        "^WH",
        "^WJ",
        "^W=",
        "^W+",
        "^W>",
        ":close",
        "^Wq",
        ":new",
        ":help",
        "^Wp",
        ":vert split a.txt",
    ];
    for folder in neovims() {
        let editors = alone(&folder);
        // In a buffer that no pane has to show.
        types(&editors, 0, "ggiKEPT");
        let first = focus(&project(&editors).tabs[0]).0.to_string();
        editors.press(&first, &["escape"]);
        types(&editors, 0, ":edit b.txt");
        let mut random: u64 = 7;
        let mut did = Vec::new();
        for _ in 0..40 {
            random = random
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let mut word = WORDS[(random >> 33) as usize % WORDS.len()];
            let count = super::panes(&project(&editors).tabs[0].layout, None).len();
            if count == 1 && [":close", "^Wq"].contains(&word) || count > 7 {
                word = if count == 1 { ":split" } else { ":close" };
            }
            did.push(word);
            types(&editors, 0, word);
            // All that it started has ended when both say the same.
            let agree = || {
                let mut all = Vec::new();
                sizes(&project(&editors).tabs[0].layout, (200.0, 60.0), &mut all);
                let pane = focus(&project(&editors).tabs[0]).0.to_string();
                let is_sized = all.iter().all(|(pane, cols, rows)| {
                    let args = [
                        "pane",
                        "set-size",
                        pane,
                        &cols.to_string(),
                        &rows.to_string(),
                    ];
                    if !editors.home.kea(&args).status.success() {
                        return false;
                    }
                    let shown = editors.home.kea(&["capture", pane, "--json"]);
                    let shown: serde_json::Value =
                        serde_json::from_slice(&shown.stdout).unwrap_or_default();
                    (&shown["cols"], &shown["rows"]) == (&json!(cols), &json!(rows))
                });
                is_sized && editors.lua(&pane, "#vim.api.nvim_list_wins()") == all.len().to_string()
            };
            eventually(&format!("they agree after {did:?}"), agree);
        }
        let pane = focus(&project(&editors).tabs[0]).0.to_string();
        let kept = "vim.fn.getbufline(vim.fn.bufnr('a.txt'), 1)[1]";
        assert_eq!(editors.lua(&pane, kept), "KEPTline 1", "after {did:?}");
    }
}

#[test]
fn a_pane_on_another_machine_splits_there() {
    for folder in neovims() {
        let editors = alone(&folder);
        let near = Near::new(&editors.home, &["pc"]);
        for (keys, wanted) in [
            (&["ctrl+w", "v"][..], &["(a | a*)"][..]),
            (&["ctrl+w", "h"], &["(a* | a)"]),
            (&["ctrl+w", "c"], &["a*"]),
        ] {
            let pane = focus(&project(&editors).tabs[0]).0.to_string();
            near.run(&[&["pane", "press", &pane][..], keys].concat());
            becomes(&editors, &keys.join(" "), wanted);
        }
    }
}
