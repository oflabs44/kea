//! What an agent learns of the editor of a person: what they see, the text as it is now, and events. The
//! person is a client that shows the editor, as the window does, and hears nothing of it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use kea_client::{EditorRoom, PaneId, Selected, Text};
use kea_protocol::state::Seen;
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

use crate::client::{Client, eventually};
use crate::editor::{Editors, SETUP, setup_folder};
use crate::pictures::{Window, room};
use crate::streams::{block_on, open};
use crate::turns::on_each;

const TEXT: &str = "one two three\n\tzwei ü 漢字 end\nfour\nfive\nsix\n";

/// All that somebody could miss after a read, and how often Neovim drew.
const STATE: &str = r#"
function! State() abort
  let registers = map(split('"-0123456789abz/:.', '\zs'), 'getreginfo(v:val)')
  let undo = undotree()
  return json_encode([mode(1), getpos('.'), getpos('v'), getpos("'<"), getpos("'>"), getpos("'["), getpos("'^"),
    \ winsaveview(), registers, getjumplist(), getchangelist(), [undo.seq_cur, undo.seq_last, undo.save_cur],
    \ b:changedtick, win_getid(), visualmode(), getcmdline(), reg_recording(), v:count, v:operator])
endfunction
lua << END
redraws = 0
vim.api.nvim_set_decoration_provider(vim.api.nvim_create_namespace('test'), {
  on_start = function() redraws = redraws + 1 end,
})
END
"#;

fn editors(folder: &Path) -> Editors {
    let editors = Editors::new(folder);
    let init = setup_folder(&editors.home).join("init.vim");
    fs::write(init, format!("{SETUP}{STATE}")).unwrap();
    fs::write(editors.home.path.join("shop/c.txt"), TEXT).unwrap();
    editors
}

fn own_room() -> Option<EditorRoom> {
    Some(room((60, 20), (100, 30)))
}

fn sockets(folder: &Path, found: &mut Vec<PathBuf>) {
    use std::os::unix::fs::FileTypeExt;
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, kind) = (entry.path(), entry.file_type().unwrap());
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if kind.is_dir() {
            sockets(&path, found);
        } else if kind.is_socket()
            && name
                .strip_prefix('n')
                .is_some_and(|n| n.parse::<u64>().is_ok())
        {
            found.push(path);
        }
    }
}

/// Asks the one Neovim directly, beside Kea.
fn ask(editors: &Editors, nvim: &Path, expression: &str) -> String {
    let mut found = Vec::new();
    sockets(&editors.home.path, &mut found);
    sockets(&editors.home.folder(), &mut found);
    let mut ask = Command::new(nvim.join("nvim"));
    ask.args(["--clean", "--server"]).arg(&found[0]);
    let out = ask.args(["--remote-expr", expression]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8([out.stdout, out.stderr].concat()).unwrap()
}

fn show(editors: &Editors, pane: &str) -> Value {
    editors.home.call(&["editor", "show", pane])["editor"].clone()
}

impl Window {
    /// Presses keys, and waits until Neovim took them.
    pub async fn does(&mut self, keys: &[&str]) {
        self.press(keys).await;
        while !self.input.is_taken() {
            let _ = timeout(Duration::from_millis(10), self.next()).await;
        }
    }
}

#[test]
fn reading_changes_nothing_for_the_person() {
    // What they do first, what it is then, how they go on, and the text after that.
    let cases: [(&[&str], &str, &[&str], &str); 9] = [
        (&["j"], "normal", &["x"], "zwei ü"),
        (&["A", "x"], "insert", &["y"], "threexy\n"),
        (&["w", "R", "x"], "replace", &["y"], "one xyo three\n"),
        (&["w", "v", "e"], "visual", &["d"], "one  three\n"),
        (&["V", "j"], "visual", &["d"], "four\nfive\nsix\n"),
        (&["ctrl+v", "l"], "visual", &["d"], "e two three\n"),
        (&["w", "g", "h"], "select", &["x"], "one xwo three\n"),
        (&["w", "2", "d"], "operator", &["w"], "one \n"),
        (
            &[":", "s", "/", "o", "n"],
            "command",
            &["e", "/", "enter"],
            " two three\n",
        ),
    ];
    on_each(|folder| {
        let editors = editors(folder);
        block_on(async {
            let pane = editors.edit("shop/c.txt", &[]);
            let connection = open(&editors.home).await;
            let mut person = Window::attach(&connection, &pane, own_room()).await;
            person.does(&["\"", "a", "y", "y", "G", "g", "g"]).await;
            for (before, mode, after, text) in cases {
                person.does(before).await;
                // The timer for the selection, and all that Neovim draws late.
                sleep(Duration::from_millis(500)).await;
                let state = || ask(&editors, folder, "State()");
                let redraws = || -> u64 {
                    let said = ask(&editors, folder, "luaeval('redraws')");
                    said.trim().parse().unwrap()
                };
                let (was, first) = (state(), redraws());
                // What the two questions of this test themselves do.
                state();
                let own = redraws() - first;
                let drawn = redraws();
                while timeout(Duration::from_millis(100), person.next())
                    .await
                    .is_ok()
                {}
                let seen = show(&editors, &pane);
                assert_eq!(seen["mode"], mode, "{seen}");
                editors.home.call(&["editor", "read", &pane]);
                editors
                    .home
                    .call(&["editor", "read", "--file", "shop/c.txt"]);
                let news = timeout(Duration::from_millis(200), person.output.next()).await;
                assert!(news.is_err(), "{before:?}: the window hears {news:?}");
                assert_eq!(state(), was, "{before:?}");
                let drew = redraws() - drawn;
                assert!(
                    drew <= own,
                    "{before:?} drew {drew} times, and {own} without a read"
                );
                person.does(after).await;
                person.does(&["escape"]).await;
                let now = editors.home.call(&["editor", "read", &pane]);
                let now = format!("{}\n", now["text"].as_str().unwrap());
                assert!(now.contains(text), "{before:?} {after:?}: {now}");
                person.does(&["escape", "u", "g", "g", "0"]).await;
            }
        });
    });
}

#[test]
fn a_neovim_that_waits_or_is_busy_says_so_soon_and_loses_nothing() {
    on_each(|folder| {
        let editors = editors(folder);
        block_on(async {
            let pane = editors.edit("shop/c.txt", &[]);
            let connection = open(&editors.home).await;
            let mut person = Window::attach(&connection, &pane, own_room()).await;
            let refused = |args: &[&str], what: &str| {
                let begun = Instant::now();
                let (_, reason, why) = editors.home.fails(args);
                let took = begun.elapsed();
                assert_eq!(reason, "no_answer", "{why}");
                assert!(why.contains(what), "{why}");
                assert!(took < Duration::from_secs(3), "{took:?}");
            };
            // The rest of a command: a register.
            person.does(&["\""]).await;
            refused(&["editor", "show", &pane], "waits for a key");
            person.does(&["b", "y", "y"]).await;
            assert!(ask(&editors, folder, "getreg('b')").starts_with("one two three"));
            // While a person thinks about a question, an agent can still read, and sees what it asks.
            person
                .command("call confirm('Sure?', \"&Yes\\n&No\")")
                .await;
            person.does(&[]).await;
            let shown = show(&editors, &pane);
            assert_eq!(shown["question"]["text"], "Sure?");
            assert_eq!(shown["question"]["choices"], json!(["Yes", "No"]));
            person.does(&["escape"]).await;
            // Busy.
            // `:sleep` would answer.
            person.command("lua vim.uv.sleep(3000)").await;
            sleep(Duration::from_millis(200)).await;
            refused(&["editor", "show"], "busy");
            sleep(Duration::from_millis(3200)).await;
            assert_eq!(show(&editors, &pane)["cursor"]["line"], 1);
        });
    });
}

#[test]
fn a_selection_has_its_text_and_its_places() {
    // The keys, the kind, first and last place as line, column, byte, and the text.
    type Place = [u64; 3];
    let cases: [(&[&str], &str, Place, Place, &str); 8] = [
        // Over half of a tab, and the wide letters. A tab has two cells here.
        (
            &["l", "ctrl+v", "j", "f", "字"],
            "block",
            [1, 2, 2],
            [2, 10, 13],
            "ne two three\n zwei ü 漢字",
        ),
        (
            &["V", "2", "j"],
            "lines",
            [1, 1, 1],
            [3, 4, 4],
            "one two three\n\tzwei ü 漢字 end\nfour",
        ),
        // Backwards, over letters of two and three bytes.
        (
            &[
                "j", "0", "f", "e", "3", "l", "o", "escape", "k", "0", "f", "字", "v", "3", "h",
            ],
            "chars",
            [2, 7, 7],
            [2, 10, 13],
            "ü 漢字",
        ),
        (
            &["w", "v", "j"],
            "chars",
            [1, 5, 5],
            [2, 4, 4],
            "two three\n\tzwe",
        ),
        (
            &["3", "G", "l", "ctrl+v", "j", "l"],
            "block",
            [3, 2, 2],
            [4, 3, 3],
            "ou\niv",
        ),
        (
            &["3", "G", "l", "ctrl+v", "j", "$"],
            "block",
            [3, 2, 2],
            [4, 5, 5],
            "our\nive",
        ),
        (
            &["v", "$"],
            "chars",
            [1, 1, 1],
            [1, 14, 14],
            "one two three",
        ),
        (&["g", "h", "right"], "chars", [1, 1, 1], [1, 2, 2], "on"),
    ];
    on_each(|folder| {
        let editors = editors(folder);
        block_on(async {
            let pane = editors.edit("shop/c.txt", &[]);
            let other = editors.edit("shop/b.txt", &[]);
            let connection = open(&editors.home).await;
            let mut person = Window::attach(&connection, &pane, own_room()).await;
            let mut beside = Window::attach(&connection, &other, own_room()).await;
            for (keys, kind, start, end, text) in cases {
                person.does(&["escape", "g", "g", "0"]).await;
                person.does(keys).await;
                let spot = |[line, column, byte]: Place| json!({"line": line, "column": column, "byte": byte});
                let wanted =
                    json!({"kind": kind, "start": spot(start), "end": spot(end), "text": text});
                let selected = |pane: &str| show(&editors, pane)["selection"].clone();
                assert_eq!(selected(&pane), wanted, "{keys:?}");
                // The keys go to another pane of the same Neovim, which ends its mode. The person still
                // sees a selection there when they come back.
                beside.does(&["l"]).await;
                assert_eq!(selected(&other), Value::Null);
                let paused = selected(&pane);
                assert_eq!(paused["kind"], kind);
                assert_eq!(paused["start"]["line"], start[0]);
                assert_eq!(paused["end"]["line"], end[0]);
                // Neovim itself copies the same, but for `$`, which it forgets with the mode.
                if !keys.contains(&"$") && !keys.contains(&"g") {
                    person.does(&["y"]).await;
                    let copied = ask(&editors, folder, "getreg('\"')");
                    assert_eq!(copied.trim_end(), text, "{keys:?}");
                }
                person.does(&["escape", "u"]).await;
            }
        });
    });
}

#[test]
fn a_selection_is_the_one_of_neovim_with_the_options_of_a_person() {
    // The options, the keys, the place of its end, and the text.
    type Place = [u64; 3];
    let cases: [(&str, &[&str], Place, &str); 8] = [
        ("selection=exclusive", &["w", "v", "e"], [1, 7, 7], "two"),
        // The cursor is behind a wide letter, and at the begin of a line.
        (
            "selection=exclusive",
            &["j", "f", "漢", "v", "l"],
            [2, 9, 10],
            "漢",
        ),
        (
            "selection=exclusive",
            &["w", "v", "j", "0"],
            [1, 14, 14],
            "two three",
        ),
        (
            "selection=exclusive",
            &["3", "G", "ctrl+v", "j", "l", "l"],
            [4, 3, 3],
            "fo\nfi",
        ),
        // Behind the end of a line.
        (
            "virtualedit=block",
            &["3", "G", "ctrl+v", "j", "9", "l"],
            [4, 5, 5],
            "four\nfive",
        ),
        (
            "vartabstop=2,6",
            &["6", "G", "ctrl+v", "j", "l", "l"],
            [7, 3, 3],
            "a\tb\nabc",
        ),
        // Two that are one letter for a person: a mark on a letter, and joined pictures.
        (
            "vartabstop=",
            &["8", "G", "l", "ctrl+v", "j"],
            [9, 2, 2],
            "b\nb",
        ),
        (
            "vartabstop=",
            &["1", "0", "G", "ctrl+v", "j", "l"],
            [11, 2, 2],
            "👩‍💻\nab",
        ),
    ];
    on_each(|folder| {
        let editors = editors(folder);
        let file = editors.home.path.join("shop/c.txt");
        fs::write(
            file,
            format!("{TEXT}a\tb\nabcdef\ne\u{301}b\nabc\n👩‍💻c\nabc\n"),
        )
        .unwrap();
        let long = editors.home.path.join("shop/long.txt");
        fs::write(long, ("a".repeat(5_000_000) + "\n").repeat(3)).unwrap();
        block_on(async {
            let pane = editors.edit("shop/c.txt", &[]);
            let connection = open(&editors.home).await;
            let mut person = Window::attach(&connection, &pane, own_room()).await;
            for (options, keys, [line, column, byte], text) in cases {
                person.does(&["escape"]).await;
                person
                    .command(&format!("set selection& virtualedit& {options}"))
                    .await;
                person.does(&["g", "g", "0"]).await;
                person.does(keys).await;
                let selected = show(&editors, &pane)["selection"].clone();
                assert_eq!(selected["text"], text, "{options} {keys:?}");
                let end = json!({"line": line, "column": column, "byte": byte});
                assert_eq!(selected["end"], end, "{options} {keys:?}");
            }
            // The person waits while Neovim reads, so it must not go through all of a long line.
            person.does(&["escape"]).await;
            person
                .command("set selection& nowrap | edit long.txt")
                .await;
            person.does(&["ctrl+v", "2", "j", "l"]).await;
            assert_eq!(show(&editors, &pane)["selection"]["text"], "aa\naa\naa");
        });
    });
}

#[test]
fn the_last_editor_with_a_file_is_the_one_that_agents_see() {
    on_each(|folder| {
        let editors = editors(folder);
        block_on(async {
            let seen = || editors.home.client().state().seen.map(|seen| seen.pane);
            let out = editors.home.kea(&["editor", "show"]);
            let said = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
            assert!(
                out.status.success() && said.contains("no editor with a file"),
                "{said}"
            );
            assert_eq!(editors.home.fails(&["editor", "read"]).1, "no_editor");

            let long = editors.edit("shop/a.txt", &[]);
            let short = editors.edit("shop/c.txt", &[]);
            let id = |pane: &str| Some(PaneId(pane.parse().unwrap()));
            eventually("the one that opened last", || seen() == id(&short));
            // An agent that presses keys goes nowhere.
            editors.press(&long, &["j"]);
            assert_eq!(seen(), id(&short));
            // A command that goes to a pane counts.
            editors.home.call(&["pane", "focus", &long]);
            assert_eq!(seen(), id(&long));
            editors.home.call(&["pane", "focus", &short]);
            let connection = open(&editors.home).await;
            let mut first = Window::attach(&connection, &long, own_room()).await;
            // Another window of the same person.
            let connection = open(&editors.home).await;
            let mut second = Window::attach(&connection, &short, own_room()).await;
            assert_eq!(seen(), id(&short), "only shown");
            // What the window sends when it goes to a pane.
            first.does(&[]).await;
            assert_eq!(seen(), id(&long));
            second.does(&["j"]).await;
            assert_eq!(seen(), id(&short));
            // A terminal takes the keys, and an agent there asks.
            let split = ["split", &editors.first, "--", "sh"];
            let terminal = editors.home.call(&split)["pane"].to_string();
            editors.home.call(&["pane", "focus", &terminal]);
            let shown = editors.home.call(&["editor", "show"]);
            assert_eq!(
                shown["editor"]["file"],
                json!(editors.home.path.join("shop/c.txt"))
            );
            assert_eq!(
                shown["editor"]["folder"],
                json!(editors.home.path.join("shop"))
            );
            // An agent gets an editor of its own project, also when somebody went to another one later.
            fs::create_dir(editors.home.path.join("bank")).unwrap();
            fs::write(editors.home.path.join("bank/b.txt"), "money\n").unwrap();
            (editors.home).call(&["project", "new", "--local", "bank", "--folder", "bank"]);
            let there = editors.home.call(&["tab", "new", "bank", "--", "sh"])["pane"].to_string();
            let of = |pane: &str| editors.home.call(&["editor", "show", "--from", pane]);
            let none = editors.home.kea(&["editor", "show", "--from", &there]);
            let none = String::from_utf8([none.stdout, none.stderr].concat()).unwrap();
            assert!(none.contains("no editor with a file"), "{none}");
            let bank = (editors.home).call(&["edit", &there, "bank/b.txt"])["pane"].to_string();
            eventually("it is seen", || seen() == id(&bank));
            assert_eq!(of(&there)["editor"]["pane"].to_string(), bank);
            assert_eq!(of(&terminal)["editor"]["pane"].to_string(), short);
            // A file that opens in an editor that is there counts too.
            let again = ["edit", &terminal, "shop/c.txt", "--reuse"];
            assert_eq!(editors.home.call(&again)["pane"].to_string(), short);
            assert_eq!(seen(), id(&short));
            editors.home.call(&["pane", "end", &bank]);

            // A page of the help has a pane of its own, and is not what the person works on.
            second.command("help").await;
            second.does(&[]).await;
            let focus = || {
                let tab = &editors.home.client().state().projects[0].tabs[0];
                tab.focus.unwrap().0.to_string()
            };
            eventually("the help has the keys", || {
                ![&short, &terminal].contains(&&focus())
                    && show(&editors, &focus())["kind"] == "help"
            });
            let help = focus();
            assert!(show(&editors, &help).get("file").is_none());
            assert_eq!(seen(), id(&short));
            editors.home.call(&["pane", "end", &help]);

            // A window for something else is no file.
            second.command("new | setlocal buftype=nofile").await;
            second.does(&[]).await;
            eventually("the other one is seen", || seen() == id(&long));
            let list = show(&editors, &short);
            assert_eq!(list["kind"], "other", "{list}");
            assert!(list.get("file").is_none(), "{list}");
            second.command("close").await;
            second.does(&[]).await;
            eventually("it is seen again", || seen() == id(&short));
            // A hidden pane is not there for the person, and neither is one that closed.
            editors.home.call(&["pane", "hide", &short]);
            assert_eq!(seen(), id(&long));
            editors.home.call(&["pane", "show", &short]);
            assert_eq!(seen(), id(&short));
            // The next server knows the last one too, before a window says it again.
            first.does(&[]).await;
            assert_eq!(seen(), id(&long));
            drop((first, second));
            assert!(editors.home.kea(&["server", "stop"]).status.success());
            editors.home.call(&["project", "list"]);
            eventually("it is seen after a restart", || seen() == id(&long));
            editors.home.call(&["pane", "close", &long]);
            assert_eq!(seen(), id(&short));
        });
    });
}

#[test]
fn the_text_is_the_one_of_now_within_its_limits() {
    on_each(|folder| {
        let editors = editors(folder);
        let shop = editors.home.path.join("shop");
        let read = |args: &[&str]| editors.home.call(&[&["editor", "read"], args].concat());
        let read_cut = |args: &[&str]| -> Value {
            let out = editors
                .home
                .kea(&[&["editor", "read", "--json"], args].concat());
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("cut here"),
                "{out:?}"
            );
            serde_json::from_slice(&out.stdout).unwrap()
        };
        let pane = editors.edit("shop/a.txt", &["--line", "50"]);
        editors.press(&pane, &["o"]);
        (editors.home).call(&["pane", "send", &pane, "new\tü"]);
        let text = read(&[&pane, "--first", "50", "--last", "52"]);
        assert_eq!(text["text"], "line 50\nnew\tü\nline 51");
        assert_eq!(
            (&text["unsaved"], &text["lines"]),
            (&json!(true), &json!(101))
        );
        // As a person reads it, with the tab.
        let out = editors
            .home
            .kea(&["editor", "read", &pane, "--first", "51", "--last", "51"]);
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "new\tü\n");
        assert_eq!(
            read(&[&pane, "--first", "101", "--last", "999"])["text"],
            "line 100"
        );
        for wrong in [["--first", "0"], ["--first", "102"]] {
            let args = ["editor", "read", &pane, wrong[0], wrong[1]];
            assert_eq!(editors.home.fails(&args).1, "invalid_params");
        }

        // The file has no pane any more, but its text is there. By a link too.
        editors.press(&pane, &["escape"]);
        editors.type_text(&pane, ":set hidden | edit b.txt");
        editors.press(&pane, &["enter"]);
        std::os::unix::fs::symlink(shop.join("a.txt"), shop.join("link.txt")).unwrap();
        for name in ["shop/a.txt", "shop/link.txt"] {
            let text = read(&["--file", name, "--first", "51", "--last", "51"]);
            assert_eq!(
                (&text["text"], &text["unsaved"]),
                (&json!("new\tü"), &json!(true))
            );
        }
        let (_, reason, _) = editors
            .home
            .fails(&["editor", "read", "--file", "shop/c.txt"]);
        assert_eq!(reason, "no_editor");

        // Many lines, one line that is too long, and bytes that are no text.
        let line = "ü".repeat(49) + "\n";
        fs::write(shop.join("many.txt"), line.repeat(200_000)).unwrap();
        let many = editors.edit("shop/many.txt", &[]);
        let begun = Instant::now();
        let text = read_cut(&[&many, "--first", "10"]);
        assert!(begun.elapsed() < Duration::from_secs(1));
        let last = text["last"].as_u64().unwrap();
        assert_eq!((last, &text["cut"]), (9 + (64 << 10) / 99, &json!(true)));
        let lines = text["text"].as_str().unwrap().lines().count() as u64;
        assert_eq!(lines, last - 9, "whole lines");
        editors.press(&many, &["V", "G"]);
        let out = editors.home.kea(&["editor", "show", &many, "--json"]);
        let selected =
            &serde_json::from_slice::<Value>(&out.stdout).unwrap()["editor"]["selection"];
        assert_eq!(
            (&selected["cut"], &selected["end"]["line"]),
            (&json!(true), &json!(200_000))
        );
        assert!(selected["text"].as_str().unwrap().len() <= 64 << 10);

        fs::write(shop.join("wide.txt"), "ü".repeat(1 << 20)).unwrap();
        let wide = editors.edit("shop/wide.txt", &[]);
        let text = read_cut(&[&wide]);
        assert_eq!(text["text"].as_str().unwrap(), "ü".repeat(32 << 10));
        fs::write(shop.join("bytes.bin"), b"a\0b\xff\nc\x1b[2J\n").unwrap();
        let bytes = editors.edit("shop/bytes.bin", &[]);
        let text = read(&[&bytes]);
        assert!(text["text"].as_str().unwrap().starts_with("a\0b"), "{text}");
        assert_eq!(text["lines"], 2);
        let out = editors.home.kea(&["editor", "read", &bytes]);
        assert!(
            !out.stdout.contains(&0x1b),
            "a terminal obeys nothing of it"
        );
    });
}

/// The next change of what the person sees. Others come between, such as that a file has unsaved text.
fn next_seen(client: &mut Client) -> Box<Seen> {
    loop {
        if let Some(seen) = client.changed().seen {
            return seen;
        }
    }
}

/// A key that somebody holds. On a busy computer, two of its keys can be so far from each other that the cursor rests.
struct Held {
    last: Option<Instant>,
    rests: u64,
}

impl Held {
    fn new() -> Held {
        Held {
            last: None,
            rests: 0,
        }
    }

    async fn key(&mut self, person: &mut Window, key: &str) {
        let last = self.last.replace(Instant::now());
        person.does(&[key]).await;
        // Less than the 250 ms of Neovim, because the times here are not quite the ones there.
        let is_rest = last.is_some_and(|last| last.elapsed() > Duration::from_millis(200));
        self.rests += u64::from(is_rest);
    }

    /// One event at the end, and at most one more for each rest.
    fn has_told(&self, events: u64) {
        let rests = self.rests;
        assert!(
            (1..=1 + rests).contains(&events),
            "{events} events, {rests} rests"
        );
    }
}

#[test]
fn events_come_when_the_cursor_rests_and_none_while_it_moves() {
    on_each(|folder| {
        let editors = editors(folder);
        block_on(async {
            let pane = editors.edit("shop/a.txt", &[]);
            let connection = open(&editors.home).await;
            let mut person = Window::attach(&connection, &pane, own_room()).await;
            person.does(&["j"]).await;
            let mut client = editors.home.client();
            let mut seen = client.subscribe(None).seen.unwrap();
            while seen.cursor.as_ref().is_none_or(|cursor| cursor.line != 2) {
                seen = next_seen(&mut client);
            }
            assert_eq!(
                seen.file,
                Text::from(editors.home.path.join("shop/a.txt").into_os_string())
            );
            let shop = Text::from(editors.home.path.join("shop").into_os_string());
            assert_eq!(seen.folder, Some(shop));
            assert_eq!(seen.cursor.unwrap().line, 2);
            assert_eq!(seen.selection, None);
            let revision = || editors.home.client().state().position.revision;
            let before = revision();
            person.does(&["5", "j", "k", "k", "l"]).await;
            let cursor = client.changed().seen.unwrap().cursor.unwrap();
            assert_eq!((cursor.line, cursor.column), (5, 2));
            sleep(Duration::from_millis(400)).await;
            assert_eq!(revision(), before + 1);
            let before = revision();
            // A key that somebody holds, for more than a second.
            let mut held = Held::new();
            held.key(&mut person, "V").await;
            for _ in 0..40 {
                held.key(&mut person, "j").await;
                sleep(Duration::from_millis(30)).await;
            }
            let mut selected = next_seen(&mut client).selection.unwrap();
            while selected.end.line != 45 {
                selected = next_seen(&mut client).selection.unwrap();
            }
            assert_eq!(selected.kind, Selected::Lines);
            assert_eq!(selected.start.line, 5);
            held.has_told(revision() - before);
            person.does(&["escape"]).await;
            assert_eq!(client.changed().seen.unwrap().selection, None);
            // Typing is one event at its end, and one for the first change of the file.
            person.does(&["o"]).await;
            let is_at = |client: &mut Client, line, column| {
                while (next_seen(client).cursor)
                    .is_none_or(|at| (at.line, at.column) != (line, column))
                {}
            };
            is_at(&mut client, 46, 1);
            sleep(Duration::from_millis(400)).await;
            let before = revision();
            let mut held = Held::new();
            for _ in 0..20 {
                held.key(&mut person, "x").await;
                sleep(Duration::from_millis(20)).await;
            }
            is_at(&mut client, 46, 21);
            held.has_told(revision() - before);
            // Another file in the same pane.
            person.does(&["escape"]).await;
            person.command("w | edit c.txt").await;
            person.does(&[]).await;
            let file = Text::from(editors.home.path.join("shop/c.txt").into_os_string());
            while next_seen(&mut client).file != file {}
        });
    });
}
