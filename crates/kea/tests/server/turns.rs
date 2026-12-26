//! Several who type into one Neovim, in turn: people at their windows, and agents with commands. Nobody may
//! change the text or the clipboard of another, or hold another up.

use std::fs;
use std::path::Path;
use std::time::Duration;

use kea_client::{EditorRoom, News, Reason, Register, Wish};
use kea_nvim::input::Input as Typed;
use serde_json::Value;
use tokio::time::{Instant, sleep, timeout};

use crate::client::eventually;
use crate::editor::{Editors, SETUP, neovims, rows, setup_folder};
use crate::pictures::{Window, layers, room};
use crate::streams::{block_on, open};

const TEXT: &str = "one two three\nfour\nfive\n";

fn with_setup(folder: &Path, more: &str) -> Editors {
    let editors = Editors::new(folder);
    let init = setup_folder(&editors.home).join("init.vim");
    fs::write(init, format!("{SETUP}{more}")).unwrap();
    fs::write(editors.home.path.join("shop/c.txt"), TEXT).unwrap();
    editors
}

/// Every Neovim at the same time.
pub fn on_each(test: impl Fn(&Path) + Sync) {
    std::thread::scope(|all| {
        for folder in neovims() {
            let test = &test;
            all.spawn(move || test(&folder));
        }
    });
}

fn own_room() -> Option<EditorRoom> {
    Some(room((60, 20), (100, 30)))
}

impl Window {
    async fn is_taken(&mut self) {
        while !self.input.is_taken() {
            let _ = timeout(Duration::from_millis(10), self.next()).await;
        }
    }

    /// Lets Vim script run, and gives what it gives.
    async fn value(&mut self, editors: &Editors, script: &str) -> String {
        let file = editors.home.path.join("value");
        let _ = fs::remove_file(&file);
        self.command(&format!(
            "call writefile([string({script}), ''], $HOME .. '/value')"
        ))
        .await;
        self.is_taken().await;
        eventually("the value", || {
            fs::read_to_string(&file).is_ok_and(|value| value.ends_with("\n\n"))
        });
        fs::read_to_string(file).unwrap().trim_end().to_owned()
    }

    async fn asks_nothing(&mut self, wait: u64) {
        let wish = timeout(Duration::from_millis(wait), self.clipboard.next()).await;
        assert!(wish.is_err(), "{wish:?}");
    }
}

/// A command of an agent, while the clients of this test go on.
async fn agent(editors: &Editors, args: &[&str]) -> (Duration, std::process::Output) {
    let begun = Instant::now();
    let kea = editors.home.command(env!("CARGO_BIN_EXE_kea"));
    let mut kea = tokio::process::Command::from(kea);
    let out = kea.args(args).output().await.unwrap();
    (begun.elapsed(), out)
}

#[test]
fn a_person_goes_on_where_they_were_after_somebody_else_typed() {
    // What they type before it, what after it, and the text then.
    let cases: [(&[&str], &[&str], &str); 11] = [
        (
            &["A", "x"],
            &["d", "d", "d", "G"],
            "one two threexdddG\nfour\nfive\n",
        ),
        (
            &["w", "i", "x"],
            &["d", "d"],
            "one xddtwo three\nfour\nfive\n",
        ),
        (&["o"], &["d", "d"], "one two three\ndd\nfour\nfive\n"),
        (&["R", "x"], &["d", "d"], "xdd two three\nfour\nfive\n"),
        (
            &["i", "ctrl+o"],
            &["w", "d", "d"],
            "one ddtwo three\nfour\nfive\n",
        ),
        (&["w", "v", "e"], &["c", "d"], "one d three\nfour\nfive\n"),
        (&["V", "j"], &["d"], "five\n"),
        (&["ctrl+v", "j", "l"], &["d"], "e two three\nur\nfive\n"),
        (
            &["g", "h", "right"],
            &["d", "d"],
            "dde two three\nfour\nfive\n",
        ),
        (
            &[":", "s", "/", "o", "n", "e", "/", "left"],
            &["x", "right", "d", "d", "enter"],
            "one two three\nfour\nfive\n",
        ),
        (
            &["/", "t", "h"],
            &["r", "enter", "x"],
            "one two hree\nfour\nfive\n",
        ),
    ];
    on_each(|folder| {
        let editors = with_setup(folder, "");
        let pane = editors.edit("shop/c.txt", &[]);
        let other = editors.edit("shop/b.txt", &[]);
        let copy = editors.home.path.join("copy.txt");
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            let mut two = Window::attach(&open(&editors.home).await, &other, own_room()).await;
            for (n, (before, after, text)) in cases.iter().enumerate() {
                one.press(before).await;
                one.is_taken().await;
                // In turn an agent and another person.
                match n % 2 {
                    0 => editors.press(&other, &["i", "z", "escape"]),
                    _ => {
                        two.press(&["i", "z", "escape"]).await;
                        two.is_taken().await;
                    }
                }
                one.press(after).await;
                let _ = fs::remove_file(&copy);
                one.press(&["escape"]).await;
                one.command(&format!("write {}", copy.display())).await;
                one.command("edit! | normal! gg0").await;
                one.is_taken().await;
                eventually("the copy", || {
                    fs::read_to_string(&copy).is_ok_and(|text| text.ends_with('\n'))
                });
                let now = fs::read_to_string(&copy).unwrap();
                assert_eq!(now, *text, "{before:?}, then {after:?}");
            }
            // The keys of the other one go to this window by themselves.
            one.press(&["A", "x"]).await;
            one.is_taken().await;
            editors.press(&other, &["ctrl+w", "p"]);
            one.press(&["d", "d"]).await;
            let line = one.value(&editors, "getline(1)").await;
            assert_eq!(line, "'one two threexdd'");

            // They typed too.
            let typed = two.value(&editors, "getline(1)").await;
            assert_eq!(typed, format!("'{}other'", "z".repeat(cases.len())));
        });
    });
}

#[test]
fn one_key_of_an_agent_elsewhere_takes_no_line_of_a_person() {
    on_each(|folder| {
        let editors = with_setup(folder, "");
        let pane = editors.edit("shop/a.txt", &[]);
        let other = editors.edit("shop/b.txt", &[]);
        let file = editors.home.path.join("shop/a.txt");
        let before = fs::read_to_string(&file).unwrap();
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            one.press(&["i"]).await;
            one.is_taken().await;
            editors.press(&other, &["j"]);
            for key in ["d", "d", "d", "G"] {
                one.press(&[key]).await;
            }
            one.press(&["escape"]).await;
            one.command("write").await;
            one.is_taken().await;
            eventually("the file is saved", || {
                fs::read_to_string(&file)
                    .is_ok_and(|now| now.ends_with("line 100\n") && now != before)
            });
            assert_eq!(fs::read_to_string(&file).unwrap(), format!("dddG{before}"));
        });
    });
}

#[test]
fn a_program_in_a_terminal_of_neovim_gets_the_text_after_somebody_else_typed() {
    on_each(|folder| {
        let editors = with_setup(folder, "");
        let pane = editors.edit("shop/c.txt", &[]);
        let other = editors.edit("shop/b.txt", &[]);
        let out = editors.home.path.join("out.txt");
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            one.command(&format!("execute 'terminal cat > {}'", out.display()))
                .await;
            one.press(&["i", "a"]).await;
            one.until("the terminal", |screen| screen.mode() == "terminal")
                .await;
            editors.press(&other, &["j"]);
            one.press(&["d", "d", "enter"]).await;
            one.is_taken().await;
            eventually("the program has it", || {
                fs::read_to_string(&out).is_ok_and(|text| text == "add\n")
            });
        });
    });
}

#[test]
fn input_for_another_pane_waits_for_the_end_of_a_command() {
    let setup = r#"
nnoremap gi :let g:a = input('? ')<CR>
nnoremap g?<CR> :let g:b = confirm('Really?', "&Yes\n&No")<CR>
let g:float = #{relative: 'editor', row: 1, col: 1, width: 9, height: 2}
nnoremap go <Cmd>call nvim_open_win(nvim_create_buf(v:false, v:true), v:true, g:float)<CR>
"#;
    let cases: [(&[&str], &[&str], &str); 7] = [
        (&["d"], &["w"], "'two three'"),
        (&["c", "i"], &["w", "d", "d", "escape"], "'dd two three'"),
        (&["r"], &["x"], "'xne two three'"),
        (&["f"], &["t", "x"], "'one wo three'"),
        // Neovim's script waits for the line, and for the answer.
        (&["g", "i"], &["d", "d", "enter"], "'one two three'"),
        (&["g", "?", "enter"], &["y"], "'one two three'"),
        // A float, as a picker has.
        (
            &["g", "o", "i"],
            &["d", "d", "escape", ":", "q", "enter"],
            "'one two three'",
        ),
    ];
    on_each(|folder| {
        let editors = with_setup(folder, setup);
        let pane = editors.edit("shop/c.txt", &[]);
        let other = editors.edit("shop/b.txt", &[]);
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            for (before, after, text) in cases {
                one.press(before).await;
                one.is_taken().await;
                let person = async {
                    sleep(Duration::from_millis(700)).await;
                    one.press(after).await;
                };
                let press = ["pane", "press", &other, "x"];
                let (_, (took, out)) = tokio::join!(person, agent(&editors, &press));
                assert!(out.status.success(), "{before:?}: {out:?}");
                assert!(took >= Duration::from_millis(600), "{before:?}: {took:?}");
                assert_eq!(one.value(&editors, "getline(1)").await, text, "{before:?}");
                one.command("edit! | normal! gg0").await;
            }
            assert_eq!(one.value(&editors, "[g:a, g:b]").await, "['dd', 1]");

            // Nobody ends it: the agent hears why, and the command goes on.
            one.press(&["d"]).await;
            one.is_taken().await;
            let press = ["pane", "press", &other, "x"];
            let (took, out) = agent(&editors, &press).await;
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(said.contains("in the middle of a command"), "{said}");
            assert!(took < Duration::from_secs(8), "{took:?}");
            one.press(&["w"]).await;
            assert_eq!(one.value(&editors, "getline(1)").await, "'two three'");

            // Their own other pane does not wait.
            let connection = open(&editors.home).await;
            let mut left = Window::attach(&connection, &pane, own_room()).await;
            let mut right = Window::attach(&connection, &other, own_room()).await;
            left.press(&["d"]).await;
            left.is_taken().await;
            let begun = Instant::now();
            right.press(&["x"]).await;
            right.is_taken().await;
            assert!(begun.elapsed() < Duration::from_secs(2));
        });
    });
}

#[test]
fn what_an_agent_starts_never_reaches_the_clipboard_of_a_person() {
    let setup = "autocmd BufReadPost *.auto let g:seen = getreg('+') | call setreg('+', 'AGENT')\n";
    on_each(|folder| {
        let editors = with_setup(folder, setup);
        fs::write(editors.home.path.join("shop/x.auto"), "x\n").unwrap();
        let pane = editors.edit("shop/c.txt", &[]);
        let later = ":lua vim.defer_fn(function() vim.fn.setreg('+', 'AGENT') G = vim.fn.getreg('*') end, 700)";
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            // The timer runs while the person does each of these.
            let cases: [(&[&str], &[&str]); 7] = [
                (&["j"], &[]),
                (&["i", "a"], &["escape"]),
                (&[":", "s", "e"], &["escape"]),
                (&["v"], &["escape"]),
                (&["d"], &["escape"]),
                (&["i", "ctrl+o"], &["escape", "escape"]),
                (
                    &[
                        "escape", ":", "e", "x", "e", "space", "'", "t", "e", "r", "m", "space",
                        "c", "a", "t", "'", "enter", "i",
                    ],
                    &["ctrl+\\", "ctrl+n"],
                ),
            ];
            for (before, after) in cases {
                editors.type_text(&pane, later);
                editors.press(&pane, &["enter"]);
                one.press(before).await;
                one.asks_nothing(1200).await;
                one.press(after).await;
                assert_eq!(one.value(&editors, "luaeval('G ~= nil')").await, "v:true");
                one.command("lua G = nil").await;
            }

            // `kea edit` is no input, so the person is still the one who typed last.
            let (_, out) = agent(&editors, &["edit", &pane, "shop/x.auto"]).await;
            assert!(out.status.success(), "{out:?}");
            one.asks_nothing(300).await;
            assert_ne!(one.value(&editors, "exists('g:seen')").await, "0");
            // Also in the middle of a command of theirs.
            fs::write(editors.home.path.join("shop/y.auto"), "y\n").unwrap();
            one.press(&["d"]).await;
            one.is_taken().await;
            agent(&editors, &["edit", &pane, "shop/y.auto"]).await;
            one.asks_nothing(300).await;
            one.press(&["escape"]).await;

            // Their own copies still arrive.
            one.command("edit! c.txt | normal! gg0").await;
            let copies: [(&[&str], &str); 7] = [
                (&["\"", "+", "y", "y"], "one two three\n"),
                (&["\"", "+", "y", "i", "w"], "one"),
                (&["i", "ctrl+o", "\"", "+", "y", "e", "escape"], "one"),
                (&["v", "l", "\"", "+", "y"], "on"),
                (&["\"", "+", "x"], "o"),
                (&["."], "n"),
                (
                    &[":", "l", "e", "t", "space", "@", "+", "=", "7", "enter"],
                    "7",
                ),
            ];
            for (keys, copied) in copies {
                one.press(keys).await;
                let wish = timeout(Duration::from_secs(5), one.clipboard.next()).await;
                let Ok(Some(Wish::Copy { text, .. })) = wish else {
                    panic!("{keys:?}: {wish:?}");
                };
                assert_eq!(text, copied, "{keys:?}");
                one.settle().await;
            }
        });
    });
}

#[test]
fn a_copy_of_an_agent_does_not_leak_to_whoever_types_right_behind_it() {
    on_each(|folder| {
        let editors = with_setup(folder, "set clipboard=unnamedplus\n");
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            for _ in 0..20 {
                let press = ["pane", "press", &pane, "y", "y"];
                let keys = async {
                    for _ in 0..30 {
                        one.press(&["l"]).await;
                        sleep(Duration::from_millis(1)).await;
                    }
                };
                tokio::join!(keys, agent(&editors, &press));
            }
            one.asks_nothing(300).await;

            // And a change of typist costs no pause.
            let mut turns = Vec::new();
            for _ in 0..9 {
                editors.press(&pane, &["l"]);
                let begun = Instant::now();
                one.press(&["h"]).await;
                one.is_taken().await;
                turns.push(begun.elapsed());
            }
            turns.sort();
            assert!(turns[4] < Duration::from_millis(60), "{turns:?}");
        });
    });
}

#[test]
fn a_copy_goes_to_the_client_that_typed_it() {
    on_each(|folder| {
        let editors = with_setup(folder, "");
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            let mut two = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            for n in 0..6 {
                let (typist, other) = match n % 2 {
                    0 => (&mut two, &mut one),
                    _ => (&mut one, &mut two),
                };
                typist.press(&["\"", "+", "y", "y", "j"]).await;
                let copied = timeout(Duration::from_secs(5), typist.clipboard.next()).await;
                let register = Register::Clipboard;
                let text = format!("line {}\n", n + 1);
                assert_eq!(copied.unwrap(), Some(Wish::Copy { register, text }));
                other.asks_nothing(100).await;
            }
        });
    });
}

#[test]
fn a_link_opens_where_the_person_sits() {
    on_each(|folder| {
        let editors = with_setup(folder, "");
        let url = "https://example.com/a?b=1";
        editors.file("links.txt", &format!("{url}\n"));
        let pane = editors.edit("shop/links.txt", &[]);
        block_on(async {
            let mut other = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            let mut typist = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            typist.press(&["g", "x"]).await;
            let wish = timeout(Duration::from_secs(5), typist.clipboard.next()).await;
            assert_eq!(wish.unwrap(), Some(Wish::Link(url.to_owned())));
            other.asks_nothing(100).await;
        });
    });
}

#[test]
fn a_client_that_gives_no_clipboard_holds_neovim_up_only_once() {
    on_each(|folder| {
        let editors = with_setup(folder, "");
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            let begun = Instant::now();
            one.command("for i in range(8) | let x = getreg('+') | endfor")
                .await;
            assert_eq!(one.value(&editors, "'done'").await, "'done'");
            assert!(begun.elapsed() < Duration::from_secs(5));
            let wish = one.clipboard.next().await.unwrap();
            assert!(matches!(wish, Wish::Paste { .. }));
            one.asks_nothing(100).await;

            // Its next input asks again.
            one.press(&["\"", "+", "P"]).await;
            let Some(Wish::Paste { paste, .. }) = one.clipboard.next().await else {
                panic!("it wants no paste");
            };
            one.clipboard.give(paste, "mine ".to_owned());
            let line = one.value(&editors, "getline(1)").await;
            assert_eq!(line, "'mine line 1'");
        });
    });
}

#[test]
fn input_of_every_length_arrives_in_its_order() {
    on_each(|folder| {
        let editors = with_setup(folder, "");
        let pane = editors.edit("shop/b.txt", &[]);
        let file = editors.home.path.join("shop/b.txt");
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            one.press(&["i"]).await;
            let mut text = String::new();
            for n in 0..150 {
                // Each in a line of its own: Neovim would draw one long line again for each key.
                let piece = format!("{n}{}\n", ".".repeat(n * 37 % 400));
                text += &piece;
                if n % 3 == 0 {
                    let paste = Typed::Paste {
                        text: piece,
                        is_last: true,
                    };
                    one.input.send_whole(paste.encode()).await;
                } else {
                    let keys: Vec<_> = piece.trim_end().chars().map(String::from).collect();
                    let keys = keys.iter().map(String::as_str).chain(["enter"]);
                    one.press(&keys.collect::<Vec<_>>()).await;
                }
            }
            one.command("write").await;
            one.is_taken().await;
            // Neovim writes the file in place, so a look in the middle of the write sees a part of it.
            let whole = format!("{text}other\n");
            eventually("the file has all of the text in its order", || {
                fs::read_to_string(&file).is_ok_and(|saved| saved == whole)
            });
        });
    });
}

const BUSY: &str = "lua local t = vim.uv.hrtime() while vim.uv.hrtime() - t <";

#[test]
fn an_agent_behind_a_person_waits_no_longer_for_a_stuck_neovim() {
    on_each(|folder| {
        let editors = with_setup(folder, "");
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            one.command(&format!("{BUSY} 60e9 do end")).await;
            sleep(Duration::from_millis(300)).await;
            for _ in 0..6 {
                one.press(&["j"]).await;
            }
            for n in 0..2 {
                one.input.resize_editor(room((61 + n, 20), (90 + n, 30)));
            }
            sleep(Duration::from_millis(100)).await;
            let (took, out) = agent(&editors, &["pane", "press", &pane, "k"]).await;
            assert!(!out.status.success());
            assert!(took < Duration::from_secs(8), "{took:?}");
        });
    });
}

#[test]
fn a_size_from_a_busy_moment_holds_and_only_the_last_one() {
    on_each(|folder| {
        let count = "let g:sizes = 0\nautocmd VimResized * let g:sizes += 1\n";
        let editors = with_setup(folder, count);
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            let before: u32 = (one.value(&editors, "g:sizes").await).parse().unwrap();
            one.command(&format!("{BUSY} 7e9 do end")).await;
            sleep(Duration::from_millis(300)).await;
            for n in 0..300 {
                let cols = 101 + n % 50;
                one.input.resize_editor(room((61 + n % 50, 20), (cols, 30)));
            }
            one.input.resize_editor(room((70, 22), (130, 35)));
            sleep(Duration::from_secs(8)).await;
            let after: u32 = (one.value(&editors, "g:sizes").await).parse().unwrap();
            assert!(after - before <= 4, "{before}, {after}");
            let captured = layers(&editors, &pane);
            let area = &captured["layers"]["area"];
            assert_eq!((&area["cols"], &area["rows"]), (&130.into(), &35.into()));
            let own: &Value = &captured["layers"]["layers"][0];
            assert_eq!((&own["cols"], &own["rows"]), (&70.into(), &22.into()));
        });
    });
}

#[test]
fn a_client_hears_that_kea_lost_a_neovim_that_lives() {
    on_each(|folder| {
        let mut editors = with_setup(folder, "");
        let pane = editors.edit("shop/a.txt", &[]);
        // The next server cannot make it send its rows again, and has to wait for that first.
        editors.type_text(
            &pane,
            ":lua vim.fn.winsaveview = function() error('no') end",
        );
        editors.press(&pane, &["enter", ":"]);
        editors.kill_server();
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            one.press(&["escape"]).await;
            loop {
                if let News::Over { reason, why, .. } = one.output.next().await.unwrap() {
                    assert_eq!(reason, Reason::NoAnswer);
                    assert!(why.contains("can still run"), "{why}");
                    break;
                }
            }
        });
    });
}

/// Kea's own setup opens the completion menu as one types. Neovim says then that it is not idle.
#[test]
fn an_open_menu_is_no_command_and_leaks_no_clipboard() {
    on_each(|folder| {
        let editors = with_setup(folder, "");
        let pane = editors.edit("shop/c.txt", &[]);
        let other = editors.edit("shop/b.txt", &[]);
        let later = ":lua vim.defer_fn(function() vim.fn.setreg('+', 'AGENT') \
                     G = vim.fn.pumvisible() end, 700)";
        block_on(async {
            let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
            editors.type_text(&pane, later);
            editors.press(&pane, &["enter"]);
            one.press(&["o", "f", "o"]).await;
            one.asks_nothing(1200).await;
            // A paste of the person, with the menu open, is still theirs.
            one.press(&["ctrl+r", "+"]).await;
            // Neovim asks twice for it.
            for _ in 0..2 {
                let wish = timeout(Duration::from_secs(5), one.clipboard.next()).await;
                let Ok(Some(Wish::Paste { paste, .. })) = wish else {
                    panic!("{wish:?}");
                };
                one.clipboard.give(paste, "MINE f".to_owned());
            }

            // An agent types elsewhere at once, and the person goes on in Insert mode.
            one.press(&["o"]).await;
            one.is_taken().await;
            sleep(Duration::from_millis(300)).await;
            let (took, out) = agent(&editors, &["pane", "press", &other, "x"]).await;
            assert!(out.status.success(), "{out:?}");
            assert!(took < Duration::from_secs(3), "{took:?}");
            one.press(&["d", "d", "escape"]).await;
            assert_eq!(one.value(&editors, "getline(2)").await, "'foMINE fodd'");
            assert_eq!(one.value(&editors, "luaeval('G')").await, "1");
        });
    });
}

/// A server knows who began a command only when it got the keys itself. So the first key after a restart ends
/// what Neovim waits for, and from then on a person who is in the middle of a command is not disturbed.
#[test]
fn a_restart_forgets_whose_command_waits_and_the_next_one_is_safe() {
    on_each(|folder| {
        let mut editors = with_setup(folder, "");
        let pane = editors.edit("shop/c.txt", &[]);
        let other = editors.edit("shop/a.txt", &[]);
        for waits in [&["d"][..], &["g"], &["\"", "a"]] {
            block_on(async {
                let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
                one.press(waits).await;
                one.is_taken().await;
                let (_, out) = agent(&editors, &["pane", "press", &other, "x"]).await;
                let said = String::from_utf8_lossy(&out.stderr).into_owned();
                assert!(
                    said.contains("in the middle of a command"),
                    "{waits:?}: {said}"
                );
            });
            editors.kill_server();
            editors.serve(env!("CARGO_BIN_EXE_kea"));
            editors.press(&other, &["x"]);
            block_on(async {
                let mut one = Window::attach(&open(&editors.home).await, &pane, own_room()).await;
                // As a motion for `d`, it would take a line of the person.
                one.press(&["j"]).await;
                one.is_taken().await;
                let text = one.value(&editors, "getline(1, '$')").await;
                assert_eq!(text, "['one two three', 'four', 'five']", "{waits:?}");
            });
        }
        // Each `x` after a restart arrived, and none of those that were refused.
        let captured = editors.home.call(&["capture", &other]);
        assert!(rows(&captured)[0].ends_with(" e 1"), "{captured:#}");
    });
}
