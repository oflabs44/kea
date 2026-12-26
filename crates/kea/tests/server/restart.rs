//! A Neovim ends, and another one starts for the same panes. Text that is not saved must never go with it.

use std::fs;
use std::thread::{scope, sleep, spawn};
use std::time::Duration;

use kea_client::Reason;
use kea_nvim::input::Input;
use kea_protocol::client::{Ask, Event, FromServer, PaneName, StreamId, encode_input};
use kea_protocol::state::{Content, Life, PaneId};
use kea_protocol::text::Text;
use serde_json::json;

use crate::client::eventually;
use crate::editor::{Editors, neovims, rows, setup_folder};
use crate::pictures::{Window, room};
use crate::screens::signal;
use crate::streams::{block_on, open};

/// The process of each editor pane, by the file that it shows. `None`: it does not run now.
fn processes(editors: &Editors) -> Vec<(String, Option<u32>)> {
    let state = editors.home.client().state();
    let tabs = state.projects.iter().flat_map(|project| &project.tabs);
    let panes = tabs.flat_map(|tab| super::panes(&tab.layout, None));
    let editor = panes.into_iter().filter_map(|pane| match &pane.content {
        Content::Editor(editor) => Some(editor.clone()),
        _ => None,
    });
    let mut found: Vec<_> = editor
        .map(|editor| {
            let Text::Utf8(file) = &editor.file else {
                panic!("{editor:?}")
            };
            let pid = match editor.state {
                Life::Running { pid } => Some(pid),
                _ => None,
            };
            (file.rsplit('/').next().unwrap().to_owned(), pid)
        })
        .collect();
    found.sort();
    found
}

fn on_each(test: impl Fn(&mut Editors) + Sync) {
    scope(|all| {
        for folder in neovims() {
            let test = &test;
            all.spawn(move || test(&mut Editors::new(&folder)));
        }
    });
}

const VIEW: &str = "vim.fn.line('.') .. ' ' .. vim.fn.col('.') .. ' ' .. vim.fn.line('w0')";

#[test]
fn the_panes_come_back_as_they_were_with_the_new_setup() {
    on_each(|editors| {
        let first = editors.edit("shop/a.txt", &["--line", "50", "--column", "3"]);
        editors.press(&first, &["z", "t", "j"]);
        let second = editors.edit("shop/a.txt", &["--line", "90"]);
        let third = editors.edit("shop/b.txt", &[]);
        let outside = editors.edit("other.txt", &[]);
        let views = [&first, &second, &third].map(|pane| editors.lua(pane, VIEW));
        let before = processes(editors);
        assert_eq!(before.len(), 4);

        let setup = setup_folder(&editors.home).join("init.vim");
        fs::write(setup, "let g:new = 'yes'\n").unwrap();
        editors.home.call(&["editor", "restart"]);
        for ((file, old), (same, new)) in before.iter().zip(processes(editors)) {
            assert_eq!(*file, same);
            assert!(new.is_some() && new != *old, "{file}: {old:?} {new:?}");
        }
        for (pane, view) in [&first, &second, &third].into_iter().zip(&views) {
            assert_eq!(editors.lua(pane, "vim.g.new"), "yes");
            assert_eq!(editors.lua(pane, VIEW), *view);
        }
        assert_eq!(editors.lua(&outside, "vim.g.new"), "yes");

        // Only the one of a pane.
        let before = processes(editors);
        editors.home.call(&["editor", "restart", &outside]);
        for ((file, old), (_, new)) in before.iter().zip(processes(editors)) {
            assert_eq!(new != *old, file == "other.txt", "{file}");
        }
    });
}

#[test]
fn nothing_restarts_that_has_something_to_lose() {
    on_each(|editors| {
        let pane = editors.edit("shop/a.txt", &[]);
        let outside = editors.edit("other.txt", &[]);
        let before = processes(editors);
        let refuses = |part: &str| {
            let out = editors.home.kea(&["editor", "restart"]);
            let why = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success() && why.contains(part), "{part}: {why}");
            assert_eq!(processes(editors), before);
        };
        // In the middle of a command, a question, a selection, and typing.
        for (keys, part) in [
            (&["g"][..], "waits for a key"),
            (&[":", "w"], "in the middle"),
            (&["v"], "in the middle"),
            (&["i"], "in the middle"),
        ] {
            editors.press(&pane, keys);
            refuses(part);
            editors.press(&pane, &["escape"]);
        }
        // Also what no pane shows, and in another Neovim than the first one.
        editors.press(&outside, &["i", "x", "escape"]);
        editors.type_text(&outside, ":enew");
        editors.press(&outside, &["enter"]);
        refuses("not saved: ~/other.txt");
        editors.type_text(&outside, ":wall");
        editors.press(&outside, &["enter"]);
        eventually("it is saved", || {
            editors.home.path.join("other.txt").exists()
        });
        // Text whose file is gone is only in Neovim.
        fs::remove_file(editors.home.path.join("shop/a.txt")).unwrap();
        refuses("a.txt");
        editors.type_text(&pane, ":w!");
        editors.press(&pane, &["enter"]);
        eventually("the file is there again", || {
            editors.home.path.join("shop/a.txt").exists()
        });
        editors.type_text(&pane, ":execute 'terminal cat'");
        editors.press(&pane, &["enter"]);
        eventually("the terminal runs", || {
            let shown = editors.home.call(&["editor", "show", &pane]);
            shown.to_string().contains("terminal")
        });
        refuses("a program still runs");
    });
}

#[test]
fn a_server_that_dies_in_the_middle_leaves_a_restart_that_goes_on() {
    on_each(|editors| {
        let pane = editors.edit("shop/a.txt", &["--line", "50"]);
        editors.edit("shop/b.txt", &[]);
        // Each time a bit later: before, in, and after the end of the old one.
        for after in [5, 20, 40, 60, 90, 130, 200, 300] {
            let before = processes(editors);
            let mut client = editors.home.client();
            // Its answer never comes.
            let asks = spawn(move || client.call("editor.restart", json!({})).is_ok());
            sleep(Duration::from_millis(after));
            editors.kill_server();
            let _ = asks.join();
            editors.serve(env!("CARGO_BIN_EXE_kea"));
            eventually(&format!("both panes run, after {after} ms"), || {
                let now = processes(editors);
                now.len() == before.len() && now.iter().all(|(_, pid)| pid.is_some())
            });
            assert_eq!(editors.lua(&pane, "vim.fn.line('.')"), "50");
        }
    });
}

#[test]
fn two_restarts_at_once_are_one() {
    on_each(|editors| {
        editors.edit("shop/a.txt", &[]);
        let editors = &*editors;
        scope(|all| {
            for _ in 0..3 {
                all.spawn(|| editors.home.call(&["editor", "restart"]));
            }
        });
        let now = processes(editors);
        assert!(matches!(&now[..], [(_, Some(_))]), "{now:?}");
    });
}

#[test]
fn a_neovim_that_hangs_at_its_end_or_in_its_setup_restarts() {
    on_each(|editors| {
        let setup = setup_folder(&editors.home).join("init.vim");
        fs::write(&setup, "autocmd VimLeavePre * while 1 | endwhile\n").unwrap();
        let pane = editors.edit("shop/a.txt", &["--line", "50"]);
        let before = processes(editors);
        // The next one hangs as it starts, and nobody can ask it anything.
        fs::write(&setup, "while 1 | endwhile\n").unwrap();
        let mut hangs = editors.home.command(env!("CARGO_BIN_EXE_kea"));
        let mut hangs = hangs.args(["editor", "restart"]).spawn().unwrap();
        eventually("the next one runs", || {
            let now = processes(editors);
            now[0].1.is_some() && now != before
        });
        fs::write(&setup, "let g:mended = 1\n").unwrap();
        editors.home.call(&["editor", "restart"]);
        let _ = hangs.wait();
        assert_eq!(editors.lua(&pane, "vim.g.mended"), "1");
        assert_eq!(editors.lua(&pane, "vim.fn.line('.')"), "50");
    });
}

#[test]
fn a_loop_in_the_setup_is_an_error_with_its_line() {
    scope(|all| {
        for folder in neovims() {
            all.spawn(move || {
                let setup = "vim.o.number = false\nlocal n = 0\nwhile true do\n  n = n + 1\nend\n";
                let editors = Editors::with_setup(&folder, Some(setup));
                let pane = editors.edit("shop/b.txt", &[]);
                assert_eq!(rows(&editors.capture(&pane))[0].trim(), "other");
                let said = editors.home.call(&["editor", "messages", &pane]);
                let said = said.to_string();
                assert!(
                    said.contains("init.lua:") && said.contains("Kea stopped it"),
                    "{said}"
                );
                // Whoever restarts it by a command has no note to read.
                let init = setup_folder(&editors.home).join("init.lua");
                fs::write(&init, "vim.o.number = false\nvim.keymap.set(1)\n").unwrap();
                let (_, reason, why) = editors.home.fails(&["editor", "restart"]);
                assert_eq!(reason, "setup");
                assert!(why.contains("(init.lua, line 2)"), "{why}");
                assert_eq!(rows(&editors.capture(&pane))[0].trim(), "other");
                fs::write(&init, "vim.o.number = false\n").unwrap();
                editors.home.call(&["editor", "restart"]);
            });
        }
    });
}

#[test]
fn a_setup_that_asks_and_a_file_that_is_gone_hold_up_no_pane() {
    on_each(|editors| {
        let pane = editors.edit("shop/a.txt", &["--line", "50"]);
        let gone = editors.edit("shop/b.txt", &[]);
        fs::write(
            setup_folder(&editors.home).join("init.vim"),
            "let g:chose = confirm('Load it?', \"&Yes\\n&No\")\n",
        )
        .unwrap();
        scope(|all| {
            all.spawn(|| editors.home.call(&["editor", "restart"]));
            eventually("it asks", || {
                editors.capture_waiting(&pane)["waits"]
                    .to_string()
                    .contains("Load it?")
            });
            fs::remove_file(editors.home.path.join("shop/b.txt")).unwrap();
            editors.press(&pane, &["n"]);
        });
        eventually("the panes show their files", || {
            let shown =
                [&pane, &gone].map(|pane| editors.home.kea(&["editor", "show", pane, "--json"]));
            shown
                .iter()
                .all(|shown| String::from_utf8_lossy(&shown.stdout).contains(".txt\""))
        });
        assert_eq!(
            editors.lua(&pane, "vim.g.chose .. ' ' .. vim.fn.line('.')"),
            "2 50"
        );
        assert_eq!(editors.lua(&gone, "vim.fn.expand('%:t')"), "b.txt");
    });
}

#[test]
fn text_that_came_as_it_refused_to_end_is_not_lost_with_the_next_try() {
    on_each(|editors| {
        let setup = setup_folder(&editors.home).join("init.vim");
        fs::write(
            setup,
            "autocmd ExitPre * call setline(1, 'mine') | sleep 300m\n",
        )
        .unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        let before = processes(editors);
        for _ in 0..2 {
            let out = editors.home.kea(&["editor", "restart"]);
            assert!(!out.status.success(), "it restarted");
            assert_eq!(processes(editors), before);
        }
        assert_eq!(editors.lua(&pane, "vim.fn.getline(1)"), "mine");
    });
}

#[test]
fn what_somebody_types_while_it_ends_goes_to_the_next_one() {
    on_each(|editors| {
        let setup = setup_folder(&editors.home).join("init.vim");
        fs::write(setup, "autocmd VimLeavePre * sleep 700m\n").unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = Window::attach(&connection, &pane, None).await;
            window.press(&["j"]).await;
            window.settle().await;
            let mut restarts = editors.home.command(env!("CARGO_BIN_EXE_kea"));
            let mut restarts = restarts.args(["editor", "restart"]).spawn().unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            window.press(&["i", "m", "i", "n", "e", "escape"]).await;
            assert_eq!(window.ends().await, Reason::Restarting);
            assert!(restarts.wait().unwrap().success());
        });
        assert_eq!(editors.lua(&pane, "vim.fn.getline(2)"), "mineline 2");
    });
}

#[test]
fn keys_that_wait_in_neovim_keep_it_from_its_end() {
    on_each(|editors| {
        let setup = setup_folder(&editors.home).join("init.vim");
        fs::write(setup, "nnoremap X <Cmd>sleep 500m<CR>\n").unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        editors.press(&pane, &["X", "i", "m", "i", "n", "e"]);
        let out = editors.home.kea(&["editor", "restart"]);
        assert!(!out.status.success(), "it restarted");
        editors.press(&pane, &["escape"]);
        assert_eq!(editors.lua(&pane, "vim.fn.getline(1)"), "mineline 1");
    });
}

#[test]
fn a_setup_with_an_error_at_each_file_keeps_no_pane_away() {
    on_each(|editors| {
        let pane = editors.edit("shop/a.txt", &["--line", "50"]);
        let setup = setup_folder(&editors.home).join("init.vim");
        for event in ["BufReadPre", "BufReadPost", "BufEnter"] {
            fs::write(&setup, format!("autocmd {event} * nosuch\n")).unwrap();
            assert_eq!(editors.home.fails(&["editor", "restart"]).1, "setup");
            assert!(
                rows(&editors.capture(&pane))[0].ends_with("line 39"),
                "{event}"
            );
            let said = editors.home.call(&["editor", "messages", &pane]);
            assert!(said.to_string().contains("nosuch"), "{event}: {said}");
            let opened = editors.home.call(&["editor", "setup", &pane]);
            editors
                .home
                .call(&["pane", "close", &opened["pane"].to_string()]);
        }
    });
}

#[test]
fn the_compiler_is_on_again_also_when_the_setup_keeps_every_event_away() {
    for folder in neovims() {
        let editors = Editors::with_setup(&folder, Some("vim.o.eventignore = 'all'\n"));
        let pane = editors.edit("shop/a.txt", &[]);
        let state = "tostring(jit.status()) .. ' ' .. tostring(debug.gethook())";
        assert_eq!(editors.lua(&pane, state), "true nil");
    }
}

#[test]
fn a_neovim_that_outlives_its_worker_gets_no_second_one_beside_it() {
    on_each(|editors| {
        let setup = setup_folder(&editors.home).join("init.vim");
        fs::write(
            setup,
            "autocmd ExitPre * call setline(1, 'mine') | sleep 500m\n",
        )
        .unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        let workers = editors.home.call(&["worker", "list"]);
        let worker = workers["workers"][0]["state"]["running"]["pid"].to_string();
        let mut restarts = editors.home.command(env!("CARGO_BIN_EXE_kea"));
        let mut restarts = restarts.args(["editor", "restart"]).spawn().unwrap();
        sleep(Duration::from_millis(200));
        signal(&worker, "-KILL");
        assert!(!restarts.wait().unwrap().success());
        let (_, _, why) = editors.home.fails(&["editor", "show", &pane]);
        assert!(why.contains("The Neovim still runs"), "{why}");
    });
}

#[test]
fn what_one_types_before_the_news_of_a_restart_comes_reaches_the_next_neovim() {
    on_each(|editors| {
        let pane = editors.edit("shop/b.txt", &[]);
        let id = PaneId(pane.parse().unwrap());
        let mut client = editors.home.client();
        let attach = |stream| Ask::AttachEditor {
            stream: StreamId(stream),
            pane: PaneName::Id(id),
            room: Some(room((80, 24), (80, 24))),
            draws: Vec::new(),
        };
        client.ask(&attach(1)).unwrap();
        scope(|all| {
            all.spawn(|| editors.home.call(&["editor", "restart"]));
            while !matches!(client.next(), Some(FromServer::Event(Event::Over { .. }))) {}
            // Its line is slow: this was on its way.
            let typed = Input::Keys(["i", "l", "a", "t", "e"].map(str::to_owned).to_vec());
            client.send(&encode_input(StreamId(1), &typed.encode()).unwrap());
        });
        eventually("the next one has the letters", || {
            rows(&editors.capture(&pane))[0].contains("late")
        });
    });
}

/// As oil.nvim shows a folder: the list comes later, and then it says so.
const LIST: &str = "
autocmd BufReadCmd oil://* lua List(vim.api.nvim_get_current_buf())
lua << E
function List(buf)
  vim.bo[buf].buftype = 'acwrite'
  local function note(...)
    local file = io.open(vim.env.HOME .. '/trace', 'a')
    file:write(vim.inspect({ ... }), '\\n')
    file:close()
  end
  vim.defer_fn(function()
    local step = 'begins'
    local swap = function() return vim.fn.swapname(buf) end
    note(step, swap(), vim.bo[buf].swapfile, vim.o.directory, vim.o.shortmess, vim.v.errmsg)
    local ok, why = xpcall(function()
      vim.api.nvim_buf_set_lines(buf, 0, -1, false, vim.split(('name '):rep(60), ' '))
      step = 'has lines'
      vim.bo[buf].modified = false
      step = 'not modified'
      vim.b[buf].oil_ready = true
      vim.api.nvim_exec_autocmds('User', { pattern = 'OilEnter', data = { buf = buf } })
      step = 'fired'
    end, debug.traceback)
    note(step, ok, why, swap(), vim.v.errmsg, vim.v.swapname, vim.fn.readdir(vim.fn.stdpath('state') .. '/swap'))
    if not ok then error(why, 0) end
  end, 200)
end
vim.api.nvim_create_autocmd('BufAdd', { nested = true, callback = function(event)
  if vim.fn.isdirectory(event.match) == 1 then
    vim.api.nvim_buf_set_name(event.buf, 'oil://' .. event.match:gsub('/$', '') .. '/')
  end
end })
E
";

#[test]
fn the_cursor_in_a_list_of_files_is_where_it_was() {
    on_each(|editors| {
        let first = editors.edit("shop/a.txt", &[]);
        fs::write(setup_folder(&editors.home).join("init.vim"), LIST).unwrap();
        editors.home.call(&["editor", "restart"]);
        fs::create_dir(editors.home.path.join("shop/src")).unwrap();
        let list = editors.edit("shop/src", &[]);
        let is_there = || editors.lua(&list, "vim.fn.line('$')") == "61";
        eventually("the list", is_there);
        editors.press(&list, &["4", "0", "j"]);
        assert_eq!(editors.lua(&list, "vim.fn.line('.')"), "41");
        editors.home.call(&["editor", "restart", &first]);
        let mut at = String::new();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            at = editors.lua(&list, "vim.fn.line('.')");
            if at == "41" && is_there() {
                return;
            }
        }
        let read = |name: String| fs::read_to_string(editors.home.path.join(name));
        let number = list.trim_start_matches(|c: char| !c.is_ascii_digit());
        panic!(
            "line {at}\n{:?}\n{}",
            read(format!("trace-{number}")),
            read("trace".to_owned()).unwrap_or_default()
        );
    });
}
