//! A Markdown file as a page: Neovim goes by the lines that the window sent ahead, and its cursor is where one sees it.

use std::fs;
use std::path::{Path, PathBuf};

use kea_nvim::input::{Input as Typed, OfPage};
use kea_nvim::page::{Ahead, Page, PageLine};
use kea_nvim::screen::Screen;

use crate::card::{sees, window};
use crate::client::eventually;
use crate::editor::Editors;
use crate::pictures::Window;
use crate::streams::{block_on, open};
use crate::turns::on_each;

const TEXT: &str =
    "# Title\n\nSome **bold** and a [link](https://a.test/x) here, on two lines.\n\nThe end.\n";

fn page(screen: &Screen) -> &Page {
    screen.page().expect("the pane shows a page").1
}

fn is_at(line: usize, byte: usize) -> impl Fn(&Screen) -> bool {
    move |screen| {
        screen
            .page()
            .is_some_and(|(_, page)| (page.at().line, page.at().byte) == (line, byte))
    }
}

/// What a window says of [`TEXT`] with `above` more lines before it. The third line is two lines of the page.
async fn looks_ahead(window: &mut Window, above: usize) {
    let (id, page) = window.screen().page().unwrap();
    let line = |line: usize, start: usize, to: usize, y: f32| PageLine {
        starts: (line + above, start),
        to: (line + above, to),
        y,
    };
    let shown = [
        (0, 2..7),
        (2, 0..5),
        (2, 7..11),
        (2, 13..20),
        (2, 21..25),
        (2, 44..64),
        (4, 0..8),
    ];
    let ahead = Ahead {
        tick: page.tick,
        half: 40.0,
        has_start: true,
        has_end: true,
        first: 0,
        last: above + 5,
        lines: vec![
            line(0, 2, 2, 0.0),
            line(2, 0, 0, 20.0),
            line(2, 45, 45, 40.0),
            line(4, 0, 0, 60.0),
        ],
        shown: shown.map(|(line, at)| (line + above, at)).to_vec(),
    };
    window
        .input
        .send_whole(Typed::Page(OfPage::Ahead, ahead.args(id)).encode())
        .await;
}

/// The person has a mapping of their own for such a file.
const SETUP: &str = "vim.cmd('autocmd FileType markdown nnoremap <buffer> j G$x')";

fn editors(folder: &Path) -> (Editors, PathBuf, String) {
    let editors = Editors::with_setup(folder, Some(SETUP));
    let file = editors.home.path.join("shop/a.md");
    fs::write(&file, TEXT).unwrap();
    let pane = editors.edit("shop/a.md", &[]);
    (editors, file, pane)
}

#[test]
fn the_keys_go_by_the_lines_of_the_page_and_never_rest_on_what_nobody_sees() {
    on_each(|folder| {
        let (editors, file, pane) = editors(folder);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            sees(&mut window, "the page", |screen| screen.page().is_some()).await;
            assert_eq!(page(window.screen()).lines.join("\n") + "\n", TEXT);
            looks_ahead(&mut window, 0).await;
            sees(&mut window, "the first letter that shows", is_at(0, 2)).await;
            // Typed at once: Neovim asks nobody.
            window.press(&["j", "j", "j", "k"]).await;
            sees(&mut window, "the second line of the text", is_at(2, 45)).await;
            // Over the address of the link, and back into its words.
            window.press(&["b"]).await;
            sees(&mut window, "the word before", is_at(2, 24)).await;
            window.press(&["w"]).await;
            sees(&mut window, "the word after", is_at(2, 44)).await;
            // Twice, and it stays in its line also where the first letters of that do not show.
            window.press(&["g", "g", "0", "0"]).await;
            sees(&mut window, "the first letter of the title", is_at(0, 2)).await;
            window.press(&["j", "j"]).await;
            sees(&mut window, "the second line again", is_at(2, 45)).await;
            // A count goes by the lines of the file.
            window.press(&["2", "j"]).await;
            sees(&mut window, "two lines of the file", is_at(4, 7)).await;

            // An agent writes above: the cursor keeps its words.
            fs::write(&file, format!("New.\n\n{TEXT}")).unwrap();
            sees(&mut window, "the new text", is_at(6, 7)).await;
            assert_eq!(page(window.screen()).lines[0], "New.");

            // A key that changes the text shows the source, and does what it does there.
            window.press(&["x"]).await;
            sees(&mut window, "the source", |screen| screen.page().is_none()).await;
        });
        let read = editors.home.call(&["editor", "read", &pane]).to_string();
        assert!(
            read.contains("The end\\n") || read.contains("The end\""),
            "{read}"
        );
    });
}

#[test]
fn a_link_opens_a_file_of_the_project_as_a_page_and_no_other() {
    on_each(|folder| {
        let (editors, file, pane) = editors(folder);
        fs::create_dir(file.with_file_name("docs")).unwrap();
        fs::write(
            file.with_file_name("docs").join("b c.md"),
            "# Other\n\n```\n# A part\n```\n\n## A `part`: one\n\nA part: one\n---\n",
        )
        .unwrap();
        fs::write(editors.home.path.join("secret.md"), "# Secret\n").unwrap();
        std::os::unix::fs::symlink("../secret.md", file.with_file_name("out.md")).unwrap();
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            sees(&mut window, "the page", |screen| screen.page().is_some()).await;
            let (id, tick) = window
                .screen()
                .page()
                .map(|(id, page)| (id, page.tick))
                .unwrap();
            window.press(&["j", "j"]).await;
            for path in [
                "../secret.md",
                "out.md",
                "/out.md",
                "docs",
                "docs%0A",
                "docs/b%20c.md#a-part-one",
            ] {
                let link = vec![id.into(), path.into()];
                let link = Typed::Page(OfPage::Follow, link);
                window.input.send_whole(link.encode()).await;
            }
            // All in one order, so the first that opens is the last one.
            sees(&mut window, "the other file", |screen| {
                screen
                    .page()
                    .is_some_and(|(_, page)| page.lines != TEXT.lines().collect::<Vec<_>>())
            })
            .await;
            assert_eq!(page(window.screen()).lines[0], "# Other");
            sees(&mut window, "the heading", |screen| {
                screen.page().is_some_and(|(_, page)| page.at().line == 6)
            })
            .await;
            // In the same page, the second one with these words.
            let link = Typed::Page(OfPage::Follow, vec![0.into(), "#a-part-one-1".into()]);
            window.input.send_whole(link.encode()).await;
            sees(&mut window, "the second heading", |screen| {
                screen.page().is_some_and(|(_, page)| page.at().line == 8)
            })
            .await;
            window.press(&["ctrl+o"]).await;
            sees(&mut window, "the heading again", |screen| {
                screen.page().is_some_and(|(_, page)| page.at().line == 6)
            })
            .await;
            // Or a client keeps the text of the first one.
            assert_ne!(page(window.screen()).began(), tick);
            window.press(&["ctrl+o"]).await;
            sees(&mut window, "the first page again", |screen| {
                screen
                    .page()
                    .is_some_and(|(_, page)| page.lines.len() == 5 && page.at().line == 2)
            })
            .await;
            // `gf` in the words of a link.
            fs::write(&file, "To [the other](docs/b%20c.md) one.\n").unwrap();
            sees(&mut window, "a link", |screen| {
                screen.page().is_some_and(|(_, page)| page.lines.len() == 1)
            })
            .await;
            window.press(&["0", "w", "w", "g", "f"]).await;
            sees(&mut window, "the other file again", |screen| {
                screen
                    .page()
                    .is_some_and(|(_, page)| page.lines[0] == "# Other")
            })
            .await;
        });
    });
}

#[test]
fn a_new_window_gets_the_page_again_and_another_pane_of_the_file_keeps_its_source() {
    on_each(|folder| {
        let (editors, file, pane) = editors(folder);
        let beside = |file: &str| {
            let file = editors.home.path.join("shop").join(file);
            let file = file.to_str().unwrap();
            let new = ["pane", "edit", &pane, file, "--direction", "right"];
            editors.home.call(&new)["pane"].to_string()
        };
        let turn = |to: &str| editors.home.call(&["editor", "page", &pane, "--to", to]);
        turn("source");
        let other = beside("a.md");
        turn("page");
        block_on(async {
            for _ in 0..2 {
                let connection = open(&editors.home).await;
                let mut own = window(&connection, &pane).await;
                sees(&mut own, "the page", |screen| {
                    screen.page().is_some_and(|(_, page)| page.lines.len() == 5)
                })
                .await;
                let other = window(&connection, &other).await;
                assert!(other.screen().page().is_none());
            }
        });
        fs::write(file.with_file_name("b.txt"), TEXT).unwrap();
        let refused = editors.home.kea(&["editor", "page", &beside("b.txt")]);
        assert!(
            format!("{refused:?}").contains("only a Markdown file"),
            "{refused:?}"
        );
    });
}

#[test]
fn a_page_gives_the_keys_back_and_takes_each_change_once() {
    on_each(|folder| {
        let (editors, file, pane) = editors(folder);
        let turn = |to: &str| editors.home.call(&["editor", "page", &pane, "--to", to]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            for to in ["page", "source", "page"] {
                turn(to);
            }
            sees(&mut window, "the page", |screen| screen.page().is_some()).await;
            // An agent changes lines at two places.
            let new = TEXT.replace("# Title", "New.\n\n# Title") + "\nMore.\n";
            fs::write(&file, &new).unwrap();
            let is_new = |screen: &Screen| {
                screen
                    .page()
                    .is_some_and(|(_, page)| page.lines.join("\n") + "\n" == new)
            };
            sees(&mut window, "the new text", is_new).await;
            sees(&mut window, "the same words", is_at(2, 0)).await;
            // Another kind of file is no page.
            window.command("setlocal filetype=text").await;
            sees(&mut window, "the source", |screen| screen.page().is_none()).await;
            // It goes to the last line and takes its last letter.
            window.press(&["j"]).await;
            sees(&mut window, "the mapping of the person", |screen| {
                let grid = screen.pane().grid.and_then(|own| screen.grid(own));
                grid.is_some_and(|grid| {
                    grid.text()
                        .iter()
                        .any(|row| row.trim_end().ends_with("More"))
                })
            })
            .await;
        });
    });
}

#[test]
fn a_comment_on_a_markdown_file_shows_on_its_page() {
    on_each(|folder| {
        let (editors, _, pane) = editors(folder);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            sees(&mut window, "the page", |screen| screen.page().is_some()).await;
            editors
                .home
                .run(&["comment", "add", "Why?", "--pane", &pane]);
            sees(&mut window, "the comment on the page", |screen| {
                let page = screen.page();
                page.is_some_and(|(_, page)| page.comments().iter().any(|one| one.text == "Why?"))
            })
            .await;
        });
    });
}

#[test]
fn a_file_that_is_open_opens_in_a_second_pane_without_an_error() {
    on_each(|folder| {
        let (editors, file, pane) = editors(folder);
        let new = [
            "pane",
            "edit",
            &pane,
            file.to_str().unwrap(),
            "--direction",
            "right",
        ];
        let other = editors.home.call(&new)["pane"].to_string();
        let said = editors.home.call(&["editor", "messages", &other]);
        assert_eq!(said["text"], "", "{said}");
    });
}

#[test]
fn a_file_opens_as_a_page_but_as_its_source_at_a_line_and_when_one_writes_it() {
    on_each(|folder| {
        let (editors, file, pane) = editors(folder);
        let is_page = |pane: &str| {
            // Turned twice, it is what it was.
            editors.home.call(&["editor", "page", pane]);
            editors.home.call(&["editor", "page", pane])["page"] == true
        };
        let open_new = |name: &str, more: &[&str]| {
            let file = file.with_file_name(name);
            let new = ["pane", "edit", &pane, file.to_str().unwrap()];
            editors.home.call(&[&new[..], more].concat())["pane"].to_string()
        };
        assert!(is_page(&pane));

        // The same pane goes to other files, as from a picker, and what the person chose for one stays.
        let turns_to = |name: &str, more: &[&str]| {
            let file = file.with_file_name(name);
            let edit = ["pane", "edit", &pane, file.to_str().unwrap(), "--reuse"];
            let used = editors.home.call(&[&edit[..], more].concat())["pane"].to_string();
            assert_eq!(used, pane);
        };
        fs::write(file.with_file_name("b.md"), TEXT).unwrap();
        turns_to("b.md", &[]);
        assert!(is_page(&pane));
        editors
            .home
            .call(&["editor", "page", &pane, "--to", "source"]);
        turns_to("a.md", &[]);
        assert!(is_page(&pane));
        turns_to("a.md", &["--line", "3"]);
        assert!(is_page(&pane), "it was a page already");
        turns_to("b.md", &[]);
        assert!(!is_page(&pane));

        // After a restart, nobody asked for the line where it was.
        editors
            .home
            .call(&["editor", "page", &pane, "--to", "page"]);
        editors.home.call(&["editor", "restart", &pane]);
        eventually("the page again", || is_page(&pane));

        fs::write(file.with_file_name("hit.md"), TEXT).unwrap();
        fs::write(file.with_file_name("empty.md"), "").unwrap();
        for (name, more) in [
            ("hit.md", &["--line", "3"][..]),
            ("empty.md", &[]),
            ("new.md", &[]),
        ] {
            assert!(!is_page(&open_new(name, more)), "{name}");
        }
    });
}
