//! Clients that show an editor pane, with each real Neovim that this machine has: they must have the
//! same picture as the server, whatever happens, and what they type, click, and copy must arrive.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use kea_client::{
    Cells, Clipboard, Connection, Draws, EditorRoom, EditorStream, Input, News, Output, PaneId,
    PaneName, Reason, Register, Wish,
};
use kea_nvim::feed::Mouse;
use kea_nvim::input::Input as Typed;
use kea_nvim::screen::{KeysGoTo, Over, Placed, Screen};
use kea_nvim::view::Follower;
use serde_json::{Value, json};
use tokio::time::{Instant, timeout};

use crate::client::eventually;
use crate::editor::{Editors, SETUP, neovims, rows, setup_folder};
use crate::streams::{block_on, open};

/// `Float` opens one of each kind.
const FLOATS: &str = "
lua << EOF
function Float(relative, more)
  local buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, { relative })
  local config = { relative = relative, width = 12, height = 3, row = 1, col = 2 }
  return vim.api.nvim_open_win(buf, false, vim.tbl_extend('force', config, more or {}))
end
EOF
";

pub fn room(size: (u16, u16), area: (u16, u16)) -> EditorRoom {
    let cells = |(cols, rows): (u16, u16)| Cells {
        cols: cols.try_into().unwrap(),
        rows: rows.try_into().unwrap(),
    };
    EditorRoom {
        size: cells(size),
        area: cells(area),
    }
}

pub struct Window {
    pub output: Output,
    pub input: Input,
    pub clipboard: Clipboard,
    follower: Follower,
    begins: usize,
}

impl Window {
    /// As a window from before the command line was data.
    pub async fn attach(connection: &Connection, pane: &str, room: Option<EditorRoom>) -> Window {
        Window::drawing(connection, pane, room, Vec::new()).await
    }

    pub async fn drawing(
        connection: &Connection,
        pane: &str,
        room: Option<EditorRoom>,
        draws: Vec<Draws>,
    ) -> Window {
        let pane = PaneName::Id(PaneId(pane.parse().unwrap()));
        let stream = connection.attach_editor(pane, room, draws).await.unwrap();
        let EditorStream {
            output,
            input,
            clipboard,
        } = stream;
        let mut window = Window {
            output,
            input,
            clipboard,
            follower: Follower::default(),
            begins: 0,
        };
        window.until("the first picture", |_| true).await;
        window
    }

    pub fn screen(&self) -> &Screen {
        self.follower.screen()
    }

    /// Takes the next news. `true`: the picture is whole.
    pub async fn next(&mut self) -> bool {
        match self.output.next().await.unwrap() {
            News::Screen { .. } => {
                self.follower.begin();
                self.begins += 1;
                false
            }
            News::Output(bytes) => self.follower.push(&bytes).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    pub async fn until(&mut self, what: &str, so: impl Fn(&Screen) -> bool) {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let news = tokio::time::timeout_at(until, self.next()).await;
            match news {
                Ok(is_whole) if is_whole && so(self.screen()) => return,
                Ok(_) => {}
                Err(_) => panic!(
                    "never: {what}. {:?} {:#?}",
                    self.screen().pane(),
                    self.text()
                ),
            }
        }
    }

    /// Takes all that comes until nothing more does.
    pub async fn settle(&mut self) {
        while timeout(Duration::from_millis(300), self.next())
            .await
            .is_ok()
        {}
    }

    pub async fn ends(&mut self) -> Reason {
        loop {
            if let News::Over { reason, .. } = self.output.next().await.unwrap() {
                return reason;
            }
        }
    }

    pub fn text(&self) -> Vec<String> {
        let own = self.screen().pane().grid;
        own.and_then(|own| self.screen().grid(own))
            .map(|grid| grid.text())
            .unwrap_or_default()
    }

    pub async fn press(&mut self, keys: &[&str]) {
        let keys = keys.iter().map(|&key| key.to_owned()).collect();
        self.input.send_whole(Typed::Keys(keys).encode()).await;
    }

    pub async fn command(&mut self, command: &str) {
        let keys: Vec<_> = command.chars().map(String::from).collect();
        let keys: Vec<_> = keys.iter().map(String::as_str).collect();
        self.press(&[&["escape", ":"], &keys[..], &["enter"]].concat())
            .await;
    }

    async fn mouse(&mut self, button: &str, action: &str, grid: u64, row: u16, col: u16) {
        let mouse = Typed::Mouse(Mouse {
            button: button.to_owned(),
            action: action.to_owned(),
            modifier: String::new(),
            grid,
            row,
            col,
        });
        self.input.send_whole(mouse.encode()).await;
    }

    /// The same cells, highlights, floats, and cursor as the server has.
    fn is_the_same_as(&self, captured: &Value) {
        let screen = self.screen();
        let layers = &captured["layers"];
        let mut grids = BTreeSet::new();
        for layer in layers["layers"].as_array().unwrap() {
            let id = layer["grid"].as_u64().unwrap();
            grids.insert(id);
            let grid = screen.grid(id).expect("the client has the grid");
            // Of the messages, only the rows that are shown.
            let shown = layer["screen"].as_array().unwrap().len();
            assert_eq!(json!(grid.text()[..shown]), layer["screen"], "grid {id}");
            let marks: Vec<Vec<_>> = (grid.rows()[..shown].iter())
                .map(|row| {
                    let mut col = 0;
                    let same = row.chunk_by(|a, b| a.highlight == b.highlight);
                    let marks = same.map(|same| {
                        col += same.len();
                        (col - same.len(), col, same[0].highlight)
                    });
                    marks.filter(|(.., highlight)| *highlight != 0).collect()
                })
                .collect();
            assert_eq!(json!(marks), layer["marks"], "the highlights of grid {id}");
        }
        let floats: Vec<_> = screen.floats().iter().map(|(id, _)| *id).collect();
        assert!(
            floats.iter().all(|id| grids.contains(id)),
            "{floats:?}, {grids:?}"
        );
        let cursor = screen.cursor();
        assert_eq!(
            json!([cursor.grid, cursor.row, cursor.col]),
            json!([
                layers["cursor"]["grid"],
                layers["cursor"]["row"],
                layers["cursor"]["col"]
            ])
        );
        assert_eq!(layers["mode"], screen.mode());
    }
}

pub fn layers(editors: &Editors, pane: &str) -> Value {
    let out = editors.home.kea(&["capture", pane, "--layers", "--json"]);
    serde_json::from_slice(&out.stdout).unwrap()
}

fn with_floats(folder: &Path) -> Editors {
    let editors = Editors::new(folder);
    let init = setup_folder(&editors.home).join("init.vim");
    // Kea's own default scrolls when the cursor comes near the edge, and these look at single rows.
    fs::write(init, format!("{SETUP}set scrolloff=0\n{FLOATS}")).unwrap();
    editors
}

#[test]
fn every_client_has_the_picture_of_the_server() {
    for folder in neovims() {
        let mut editors = with_floats(&folder);
        let code: String = (1..400)
            .map(|n| {
                format!(
                    "fn f{n}() {{ let ü{n} = \"漢字 {n}\"; }} // {}\n",
                    "x".repeat(n % 90)
                )
            })
            .collect();
        fs::write(editors.home.path.join("shop/a.rs"), code).unwrap();
        let pane = editors.edit("shop/a.rs", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut one = Window::attach(&connection, &pane, Some(room((90, 30), (120, 40)))).await;
            let mut looks = Window::attach(&open(&editors.home).await, &pane, None).await;
            // It takes nothing until the end.
            let mut slow = Window::attach(&open(&editors.home).await, &pane, None).await;
            let steps: [&[&str]; 14] = [
                &["ctrl+d"],
                &["ctrl+u"],
                &["j"],
                &["G"],
                &["g", "g"],
                &["d", "d"],
                &["p"],
                &["u"],
                &["o", "漢", "ü", "<", "escape"],
                &["V", "j", "escape"],
                &["z", "t"],
                &["ctrl+e"],
                &["w"],
                &["x"],
            ];
            // Always the same numbers, so that a failure comes again.
            let mut seed: u32 = 7;
            let mut dice = move |sides: u32| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (seed >> 16) % sides
            };
            for step in 0..500 {
                match dice(25) {
                    0 => {
                        let size = (40 + dice(120) as u16, 5 + dice(50) as u16);
                        one.input
                            .resize_editor(room(size, (size.0 + 20, size.1 + 3)));
                    }
                    1 => {
                        let float = "lua F = F and vim.api.nvim_win_close(F, true) or not F and Float('cursor') or nil";
                        one.command(float).await;
                    }
                    _ => one.press(steps[dice(steps.len() as u32) as usize]).await,
                }
                if step % 100 == 99 {
                    one.settle().await;
                    looks.settle().await;
                }
            }
            one.settle().await;
            looks.settle().await;
            let captured = layers(&editors, &pane);
            for window in [&mut one, &mut looks, &mut slow] {
                window.settle().await;
                window.is_the_same_as(&captured);
            }
            assert!(one.input.is_taken());
            assert_eq!(one.begins, 1);
            assert!(slow.begins > 1, "it got a new picture for the old changes");

            // The connection goes, and the server too.
            let rows = one.text();
            drop((one, looks, slow, connection));
            editors.kill_server();
            editors.serve(env!("CARGO_BIN_EXE_kea"));
            let mut again = Window::attach(&open(&editors.home).await, &pane, None).await;
            again.settle().await;
            again.is_the_same_as(&layers(&editors, &pane));
            assert_eq!(again.text(), rows);
        });
    }
}

#[test]
fn each_float_says_where_it_stands() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            // The pane has more rows than Neovim's own screen.
            let own = room((60, 50), (100, 30));
            let mut window = Window::attach(&open(&editors.home).await, &pane, Some(own)).await;
            window.press(&["4", "5", "G"]).await;
            window
                .until("its size", |screen| {
                    screen.cursor().row == 44
                        && (screen.pane().grid)
                            .and_then(|id| screen.grid(id))
                            .is_some_and(|grid| (grid.cols(), grid.rows().len()) == (60, 50))
                })
                .await;
            let grid = window.screen().pane().grid.unwrap();
            let kinds = [
                ("editor", "{ row = 5, col = 80 }", Over::Area, (5.0, 80.0)),
                // Neovim keeps it on its screen, whose last row is that of the messages.
                ("editor", "{ row = 90, col = 95 }", Over::Area, (26.0, 88.0)),
                (
                    "win",
                    "{ row = 40, col = 30 }",
                    Over::Window(grid),
                    (40.0, 30.0),
                ),
                (
                    "win",
                    "{ anchor = 'SE', row = 40, col = 30 }",
                    Over::Window(grid),
                    (37.0, 18.0),
                ),
                (
                    "cursor",
                    "{ row = 1, col = 0 }",
                    Over::Window(grid),
                    (45.0, 6.0),
                ),
            ];
            for (relative, more, over, (row, col)) in kinds {
                window
                    .command(&format!("lua F = Float('{relative}', {more})"))
                    .await;
                window
                    .until(more, |screen| {
                        let floats = screen.floats();
                        let float = floats.iter().find(|(_, float)| float.zindex == 50);
                        float.is_some_and(|(id, _)| {
                            screen.placed(*id) == Some(Placed { over, row, col })
                                && screen.grid(*id).unwrap().text()[0].ends_with(relative)
                        })
                    })
                    .await;
                window.command("lua vim.api.nvim_win_close(F, true)").await;
                window
                    .until("no float", |screen| screen.floats().is_empty())
                    .await;
            }

            // A window with another size types: Neovim's screen follows it, and goes back.
            let columns = || layers(&editors, &pane)["layers"]["area"]["cols"].clone();
            let smaller = Some(room((30, 20), (50, 22)));
            let mut other = Window::attach(&open(&editors.home).await, &pane, smaller).await;
            eventually("the area of the second window", || columns() == 50);
            window.press(&["j"]).await;
            window.settle().await;
            eventually("the area of the first one", || columns() == 100);
            other.press(&["j"]).await;
            other.settle().await;
            eventually("the second one again", || columns() == 50);
            drop(other);
            window.settle().await;
            eventually("it is gone", || columns() == 100);
        });
    }
}

#[test]
fn a_client_knows_what_gets_its_keys() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        let second = editors.edit("shop/b.txt", &[]);
        block_on(async {
            let own = Some(room((60, 20), (100, 30)));
            let mut window = Window::attach(&open(&editors.home).await, &pane, own).await;
            let goes = |to: fn(KeysGoTo) -> bool| move |screen: &Screen| to(screen.keys_go_to());
            let pane_has = goes(|to| to == KeysGoTo::Pane);
            window.press(&["j"]).await;
            window.until("its pane", pane_has).await;
            window.press(&[":", "e"]).await;
            window
                .until("the command line", |screen| {
                    screen.keys_go_to() == KeysGoTo::CommandLine
                        && screen.messages().iter().any(|row| row == ":e")
                })
                .await;
            window
                .command("lua vim.api.nvim_set_current_win(Float('editor'))")
                .await;
            window
                .until("a float", goes(|to| matches!(to, KeysGoTo::Float(_))))
                .await;
            window.command("quit").await;
            window.until("the pane again", pane_has).await;
            window.press(&["g"]).await;
            window.until("it waits", |screen| screen.pane().waits).await;
            window.press(&["escape"]).await;
            window
                .until("it does not wait", |screen| !screen.pane().waits)
                .await;
            window.command("call confirm('Really?')").await;
            window
                .until("the question", |screen| {
                    // Neovim answers it on its command line.
                    screen.keys_go_to() == KeysGoTo::CommandLine
                        && screen.messages().iter().any(|row| row.contains("Really?"))
                })
                .await;
            window.press(&["enter"]).await;
            window.until("answered", pane_has).await;
            editors.press(&second, &["j"]);
            window
                .until("the other pane", goes(|to| to == KeysGoTo::Elsewhere))
                .await;
        });
    }
}

#[test]
fn a_click_and_a_wheel_reach_the_window_under_them() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        let second = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let own = Some(room((60, 50), (100, 20)));
            let connection = open(&editors.home).await;
            let mut window = Window::attach(&connection, &pane, own).await;
            let mut other = Window::attach(&connection, &second, own).await;
            window.settle().await;
            let grid = window.screen().pane().grid.unwrap();
            // Below the last row of Neovim's own screen.
            window.mouse("left", "press", grid, 45, 8).await;
            window.mouse("left", "release", grid, 45, 8).await;
            let at = |row| {
                move |screen: &Screen| screen.cursor().grid == grid && screen.cursor().row == row
            };
            window.until("the clicked row", at(45)).await;
            assert_eq!(window.screen().keys_go_to(), KeysGoTo::Pane);
            // Neovim forgets the place of an event when the next one comes too early.
            for _ in 0..10 {
                window.mouse("left", "press", grid, 2, 6).await;
                window.mouse("left", "drag", grid, 4, 8).await;
                window.mouse("left", "release", grid, 4, 8).await;
                window
                    .until("a selection", |screen| {
                        screen.mode() == "visual" && screen.cursor().row == 4
                    })
                    .await;
                window.press(&["escape"]).await;
                window
                    .until("no selection", |screen| screen.mode() == "normal")
                    .await;
            }

            // The wheel scrolls the pane under it, by the one row that the window asks for, and the keys stay where they
            // were.
            other.settle().await;
            let below = other.screen().pane().grid.unwrap();
            other.mouse("wheel", "down", below, 3, 3).await;
            let scrolled = |screen: &Screen| {
                let first = &screen.grid(below).unwrap().text()[0];
                first.ends_with(" line 2")
            };
            other.until("it scrolled", scrolled).await;
            assert!(!other.screen().pane().is_current);
            assert!(window.text()[0].ends_with(" line 1"));

            // The window asks for rows ahead and gives them back. The cursor stays in the first or the second line, where
            // the one row of before moved it.
            for action in ["down", "down", "down", "down", "up", "up", "up", "up", "up"] {
                other.mouse("wheel", action, below, 3, 3).await;
            }
            other.press(&["i", "Z", "escape"]).await;
            other
                .until("text at the cursor", |screen| {
                    let rows = screen.grid(below).unwrap().text();
                    let at = rows.iter().position(|row| row.contains('Z'));
                    assert!(at.is_none_or(|at| at < 2), "in row {at:?}");
                    at.is_some()
                })
                .await;

            // What makes no sense is dropped, and the client hears it.
            window.input.send_whole(b"nonsense".to_vec()).await;
            loop {
                if let News::InputDropped { bytes, reason } = window.output.next().await.unwrap() {
                    assert_eq!((bytes, reason), (8, Reason::InvalidParams));
                    break;
                }
            }
        });
    }
}

#[test]
fn the_clipboard_is_the_one_of_the_client() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        let init = setup_folder(&editors.home).join("init.vim");
        fs::write(init, format!("{SETUP}set clipboard=unnamedplus\n")).unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        // Nobody is there: a paste has what was copied last.
        editors.press(&pane, &["y", "y", "p"]);
        let first = |n: usize| {
            let captured = editors.home.kea(&["capture", &pane, "--json"]);
            let captured: Value = serde_json::from_slice(&captured.stdout).unwrap();
            rows(&captured)[n].trim_start().to_owned()
        };
        assert!(first(1).ends_with("line 1"));
        block_on(async {
            let own = Some(room((60, 20), (100, 30)));
            let mut window = Window::attach(&open(&editors.home).await, &pane, own).await;
            window.press(&["G", "y", "y"]).await;
            let copied = window.clipboard.next().await.unwrap();
            let register = Register::Clipboard;
            let text = "line 100\n".to_owned();
            assert_eq!(copied, Wish::Copy { register, text });

            window.press(&["g", "g", "P"]).await;
            let Some(Wish::Paste { paste, register }) = window.clipboard.next().await else {
                panic!("it wants no paste");
            };
            assert_eq!(register, Register::Clipboard);
            window.clipboard.give(paste, "from the Mac\r\nü".to_owned());
            window
                .until("the paste", |screen| {
                    let own = screen.grid(screen.pane().grid.unwrap()).unwrap().text();
                    own[0].ends_with("from the Mac") && own[1].ends_with("üline 1")
                })
                .await;

            // A client that does not answer holds nothing up for long, and pastes nothing.
            let begun = Instant::now();
            window.press(&["P", "x"]).await;
            let wanted = window.clipboard.next().await.unwrap();
            assert!(matches!(wanted, Wish::Paste { .. }));
            while !window.input.is_taken() {
                window.settle().await;
            }
            eventually("Neovim goes on", || first(0).ends_with("rom the Mac"));
            assert!(begun.elapsed() < Duration::from_secs(8));

            // The `x` copied too.
            let text = "f".to_owned();
            let copied = window.clipboard.next().await.unwrap();
            assert_eq!(copied, Wish::Copy { register, text });

            // What an agent types beside the client neither changes its clipboard nor reads it.
            editors.press(&pane, &["escape", "g", "g", "y", "y", "P"]);
            eventually("the agent has its own copy", || {
                first(0).ends_with("rom the Mac") && first(1).ends_with("rom the Mac")
            });
            let asked = timeout(Duration::from_millis(300), window.clipboard.next()).await;
            assert!(asked.is_err(), "{asked:?}");

            // Also not when it still waits to run while the client types.
            editors.type_text(&pane, ":sleep 3 | normal P");
            editors.press(&pane, &["enter"]);
            window.press(&["j"]).await;
            let asked = timeout(Duration::from_secs(4), window.clipboard.next()).await;
            assert!(asked.is_err(), "{asked:?}");

            // Too long only as JSON: the connection stays, and the next copy arrives.
            window
                .command("call setreg('+', repeat(nr2char(1), 1000000))")
                .await;
            window.command("call setreg('+', 'after it')").await;
            let copied = window.clipboard.next().await.unwrap();
            let text = "after it".to_owned();
            assert_eq!(copied, Wish::Copy { register, text });
        });
    }
}

#[test]
fn a_pane_without_a_picture_says_so() {
    for folder in neovims() {
        let mut editors = with_floats(&folder);
        let init = setup_folder(&editors.home).join("init.vim");
        // Neovim's own window for them. Kea has a list there.
        fs::write(init, format!("{SETUP}nunmap q:\n")).unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        // The second is no question: Neovim itself does not say that it waits.
        for (keys, said) in [(":set nu", ":set nu"), ("q:", "")] {
            editors.type_text(&pane, keys);
            editors.kill_server();
            editors.serve(env!("CARGO_BIN_EXE_kea"));
            // At first, the new server does not have what Neovim said before.
            eventually(&format!("the notice after {keys}"), || {
                let captured = editors.home.kea(&["capture", &pane]);
                let notice = String::from_utf8_lossy(&captured.stderr).into_owned();
                let none = "Kea has no picture yet: Neovim waits for a key";
                assert!(notice.contains(none), "{keys}: {notice}");
                notice.contains(said)
            });
            block_on(async {
                let own = Some(room((60, 20), (100, 30)));
                let mut window = Window::attach(&open(&editors.home).await, &pane, own).await;
                assert_eq!(window.screen().pane().grid, None, "{keys}");
                // The first news can come before Kea knows that Neovim waits.
                if !window.screen().pane().waits {
                    let waits = |screen: &Screen| screen.pane().waits;
                    window.until("the word that it waits", waits).await;
                }
                if keys == "q:" {
                    // It goes back to the command line, and drops the keys behind it.
                    window.press(&["ctrl+c"]).await;
                    window
                        .until("the command line", |screen| {
                            screen.keys_go_to() == KeysGoTo::CommandLine
                        })
                        .await;
                }
                window.press(&["escape"]).await;
                window
                    .until(&format!("the picture after {keys}"), |screen| {
                        let own = screen.pane().grid.and_then(|id| screen.grid(id));
                        !screen.pane().waits
                            && own.is_some_and(|grid| grid.text()[0].ends_with("line 1"))
                    })
                    .await;
                window.press(&["escape"]).await;
            });
        }
    }
}

/// The window attaches while the setup still runs, as the app does.
#[test]
fn an_answer_to_a_question_of_the_setup_arrives_at_once() {
    for folder in neovims() {
        block_on(async {
            let editors = Editors::new(&folder);
            let setup = setup_folder(&editors.home).join("init.vim");
            fs::write(setup, "let g:answer = confirm('Sure?', \"&Yes\\n&No\")\n").unwrap();
            let connection = open(&editors.home).await;
            let mut edit = editors.home.command(env!("CARGO_BIN_EXE_kea"));
            let mut edit = (edit.args(["edit", &editors.first, "shop/b.txt"]))
                .spawn()
                .unwrap();
            let mut pane = String::new();
            eventually("the pane is there", || {
                let project = &editors.home.client().state().projects[0];
                let panes = crate::panes(&project.tabs[0].layout, None);
                let new = panes.iter().map(|pane| pane.id.0.to_string());
                pane = new.filter(|id| *id != editors.first).collect();
                !pane.is_empty()
            });
            // Its Neovim runs.
            let name = || PaneName::Id(PaneId(pane.parse().unwrap()));
            while connection
                .attach_editor(name(), None, Vec::new())
                .await
                .is_err()
            {}
            let own = Some(room((80, 10), (100, 30)));
            let mut window = Window::attach(&connection, &pane, own).await;
            window.settle().await;
            assert!(window.screen().messages().join(" ").contains("Sure?"));
            // So the app says that the pane has the keys.
            window.press(&[]).await;
            let answered = Instant::now();
            window.press(&["n"]).await;
            let is_open = |screen: &Screen| screen.pane().grid.is_some();
            window.until("the file", is_open).await;
            let took = answered.elapsed();
            assert!(took < Duration::from_secs(5), "{took:?}");
            edit.wait().unwrap();
        });
    }
}

#[test]
fn a_message_goes_with_the_next_key_and_comes_again() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = Window::attach(&connection, &pane, None).await;
            let has = |screen: &Screen| screen.messages().join(" ").contains("oldest change");
            // Neovim draws the second one only when the first is gone.
            for _ in 0..2 {
                window.press(&["u"]).await;
                window.until("the message", has).await;
                window.press(&["l"]).await;
                window.until("no message", |screen| !has(screen)).await;
            }
        });
    }
}

#[test]
fn the_window_has_what_the_app_draws_itself() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = Window::attach(&connection, &pane, None).await;
            // The keys of a command that is not whole stay, also while Neovim records.
            window.press(&["q", "a"]).await;
            let records = |screen: &Screen| screen.pane().records == Some('a');
            window.until("the register", records).await;
            window.press(&["2"]).await;
            window.settle().await;
            window.press(&["d"]).await;
            let has = |keys: &'static str| {
                move |screen: &Screen| screen.messages().iter().any(|row| row.trim() == keys)
            };
            window.until("the keys", has("2d")).await;
            window.settle().await;
            assert!(
                has("2d")(window.screen()),
                "{:?}",
                window.screen().messages()
            );
            // With a selection, its size stood there.
            window.press(&["escape", "v", "l"]).await;
            window.settle().await;
            window.press(&["\"", "a"]).await;
            window.until("the register's name", has("\"a")).await;
            window.settle().await;
            assert!(has("\"a")(window.screen()));
            window.press(&["escape", "escape", "q"]).await;
            let is_over = |screen: &Screen| screen.pane().records.is_none();
            window.until("the end of it", is_over).await;

            // A bar of the person, set for all windows, for one, and where Neovim says nothing of it.
            let first = window.text()[0].clone();
            for command in [
                "set winbar=BAR",
                "setlocal winbar=BAR",
                "autocmd CursorHold,CursorMoved * let &winbar = 'BAR'",
            ] {
                window.command(command).await;
                window.press(&["l", "h"]).await;
                window.settle().await;
                assert_eq!(window.text()[0], first, "{command}");
            }

            // A sign has its own name, and not that of the group it links to.
            let sign = "lua vim.diagnostic.set(vim.api.nvim_create_namespace('d'), 0, \
                        {{ lnum = 0, col = 0, message = 'no' }})";
            window.command(sign).await;
            let has_name = |screen: &Screen| {
                let own = screen.pane().grid.and_then(|grid| screen.grid(grid));
                let mut cells = own
                    .into_iter()
                    .flat_map(|grid| grid.rows().iter().flatten());
                cells.any(|cell| {
                    let info = screen.highlight(cell.highlight).map(|(_, info)| info);
                    info.is_some_and(|info| info.to_string().contains("DiagnosticSignError"))
                })
            };
            window.until("the sign", has_name).await;
        });
    }
}

#[test]
fn a_long_paste_goes_in_pieces_and_arrives_once() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        let pane = editors.edit("shop/b.txt", &[]);
        let file = editors.home.path.join("shop/b.txt");
        block_on(async {
            let own = Some(room((60, 20), (100, 30)));
            let mut window = Window::attach(&open(&editors.home).await, &pane, own).await;
            let text: String = (0..20_000).map(|n| format!("row {n}\n")).collect();
            let mut pieces = text.as_bytes().chunks(16 << 10).peekable();
            while let Some(piece) = pieces.next() {
                let text = String::from_utf8(piece.to_vec()).unwrap();
                let is_last = pieces.peek().is_none();
                (window
                    .input
                    .send_whole(Typed::Paste { text, is_last }.encode()))
                .await;
            }
            window.command("write").await;
            while !window.input.is_taken() {
                window.settle().await;
            }
            eventually("the file has it", || {
                fs::read_to_string(&file).is_ok_and(|now| now == format!("o{text}ther\n"))
            });
        });
    }
}

#[test]
fn a_client_hears_when_its_pane_or_its_neovim_goes() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        let second = editors.edit("shop/b.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut one = Window::attach(&connection, &pane, None).await;
            let mut two = Window::attach(&connection, &second, None).await;
            editors.home.call(&["pane", "close", &pane]);
            assert_eq!(one.ends().await, Reason::NoSuchPane);
            let empty = PaneName::Id(PaneId(editors.first.parse().unwrap()));
            assert!(
                connection
                    .attach_editor(empty, None, Vec::new())
                    .await
                    .is_err()
            );
            // The other one goes on.
            editors.press(&second, &["x"]);
            two.until("the change", |screen| {
                let own = screen.pane().grid.and_then(|id| screen.grid(id));
                own.is_some_and(|grid| grid.text()[0].ends_with(" ther"))
            })
            .await;
            editors.type_text(&second, ":q!");
            editors.press(&second, &["enter"]);
            assert!(matches!(
                two.ends().await,
                Reason::Ended | Reason::NoSuchPane
            ));
        });
    }
}

/// What Kea draws itself is no text of Neovim, also when the setup of the person says how that text looks.
#[test]
fn a_fold_and_a_diff_have_no_text_of_neovim() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        let text: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        fs::write(editors.home.path.join("shop/a.txt"), text).unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = Window::attach(&connection, &pane, None).await;
            let folds = |screen: &Screen| {
                let own = screen.pane().grid;
                own.map_or(vec![], |own| screen.folds(own).to_vec())
            };
            window.command("3,6fold").await;
            window.command("9,20fold").await;
            window
                .until("the folds", |screen| folds(screen) == [4, 12])
                .await;
            window.settle().await;
            assert_eq!(window.text()[2].trim(), "2 line 3");
            // A client that comes later has them too.
            let late = Window::attach(&open(&editors.home).await, &pane, None).await;
            assert_eq!(folds(late.screen()), [4, 12]);

            window.command("set foldtext=foldtext()").await;
            window.command("setlocal fillchars=fold:-,diff:-").await;
            window.settle().await;
            assert_eq!(window.text()[2].trim(), "2 line 3");

            window.press(&["z", "R"]).await;
            window
                .until("no folds", |screen| folds(screen).is_empty())
                .await;
            window.command("diffthis").await;
            window.command("new").await;
            window
                .command("call setline(1, ['line 1', 'line 3'])")
                .await;
            window.command("diffthis").await;
            window.settle().await;
            // The other window belongs to no pane, so the server has its rows.
            let grids = (0..20).filter_map(|id| window.screen().grid(id));
            let all: Vec<_> = grids.flat_map(|grid| grid.text()).collect();
            assert!(!all.iter().any(|row| row.contains("---")), "{all:#?}");
        });
    }
}

/// Neovim asks for a key after a message of some rows. The key also does its own work.
#[test]
fn a_key_after_a_long_message_is_not_lost() {
    for folder in neovims() {
        let editors = with_floats(&folder);
        fs::write(editors.home.path.join("shop/a.txt"), "one\ntwo\nthree\n").unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = Window::attach(&connection, &pane, None).await;
            let line = |screen: &Screen| {
                let own = screen.pane().grid;
                (own == Some(screen.cursor().grid)).then(|| screen.cursor().row)
            };
            window.command("lua print('a\\nb\\nc')").await;
            window.until("the message", Screen::is_long_message).await;
            window.press(&["j"]).await;
            let is_next = |screen: &Screen| !screen.is_long_message() && line(screen) == Some(1);
            window.until("the next line", is_next).await;

            // Enter only ends it.
            window.command("lua print('a\\nb\\nc')").await;
            window.until("the message", Screen::is_long_message).await;
            window.press(&["enter"]).await;
            window
                .until("the end of it", |screen| !screen.is_long_message())
                .await;
            window.settle().await;
            assert_eq!(line(window.screen()), Some(1));

            // A question is none, and its answer arrives.
            window
                .command("let g:said = confirm('Sure?', \"&Yes\\n&No\")")
                .await;
            let asks = |screen: &Screen| screen.mode().starts_with("cmdline");
            window.until("the question", asks).await;
            window.settle().await;
            assert!(!window.screen().is_long_message());
            window.press(&["n"]).await;
            window.settle().await;
            window.command("call setline(1, g:said)").await;
            window.settle().await;
            assert_eq!(window.text()[0].trim(), "1 2");

            // A click goes to its place, and the wheel moves the text.
            window.command("lua print('a\\nb\\nc')").await;
            window.until("the message", Screen::is_long_message).await;
            let own = window.screen().pane().grid.unwrap();
            window.mouse("left", "press", own, 2, 0).await;
            window.mouse("left", "release", own, 2, 0).await;
            let is_there = |screen: &Screen| !screen.is_long_message() && line(screen) == Some(2);
            window.until("the line of the click", is_there).await;
            window.command("lua print('a\\nb\\nc')").await;
            window.until("the message", Screen::is_long_message).await;
            window.mouse("wheel", "down", own, 0, 0).await;
            let is_moved = |screen: &Screen| {
                let first = screen.viewport(own).and_then(|port| port[2].as_u64());
                !screen.is_long_message() && first > Some(0)
            };
            window.until("the moved text", is_moved).await;
        });
    }
}
