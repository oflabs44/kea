//! A Markdown file as a page: Neovim goes by the lines that the window sent ahead, and its cursor is where one sees it.

use std::fs;
use std::path::{Path, PathBuf};

use kea_nvim::input::Input as Typed;
use kea_nvim::page::{Ahead, FileLink, Page, PageLine};
use kea_nvim::screen::Screen;

use crate::card::{sees, window};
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
        files: Vec::new(),
        shown: shown.map(|(line, at)| (line + above, at)).to_vec(),
    };
    window
        .input
        .send_whole(Typed::Ahead(ahead.args(id)).encode())
        .await;
}

fn editors(folder: &Path) -> (Editors, PathBuf, String) {
    let editors = Editors::with_setup(folder, None);
    let file = editors.home.path.join("shop/a.md");
    fs::write(&file, TEXT).unwrap();
    let pane = editors.edit("shop/a.md", &[]);
    (editors, file, pane)
}

#[test]
fn the_keys_go_by_the_lines_of_the_page_and_never_rest_on_what_nobody_sees() {
    on_each(|folder| {
        let (editors, file, pane) = editors(folder);
        assert_eq!(editors.home.call(&["editor", "page", &pane])["page"], true);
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
        fs::write(file.with_file_name("docs").join("b c.md"), "# Other\n").unwrap();
        fs::write(editors.home.path.join("secret.md"), "# Secret\n").unwrap();
        std::os::unix::fs::symlink("../secret.md", file.with_file_name("out.md")).unwrap();
        editors.home.call(&["editor", "page", &pane]);
        block_on(async {
            let connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            sees(&mut window, "the page", |screen| screen.page().is_some()).await;
            let (id, tick) = window
                .screen()
                .page()
                .map(|(id, page)| (id, page.tick))
                .unwrap();
            let files = [
                "../secret.md",
                "out.md",
                "/out.md",
                "docs",
                "docs/b%20c.md#part",
            ];
            let files = files.iter().enumerate();
            let files = files
                .map(|(at, path)| FileLink {
                    starts: (2, at),
                    ends: (2, at),
                    path: (*path).to_owned(),
                })
                .collect();
            let shown = vec![(0, 2..7), (2, 0..5), (4, 0..8)];
            let ahead = Ahead {
                tick,
                last: 5,
                files,
                shown,
                ..Ahead::default()
            };
            window
                .input
                .send_whole(Typed::Ahead(ahead.args(id)).encode())
                .await;
            for at in 0..5u64 {
                let link = vec![id.into(), 2.into(), at.into()];
                window.input.send_whole(Typed::Follow(link).encode()).await;
            }
            // All in one order, so the first that opens is the last one.
            sees(&mut window, "the other file", |screen| {
                screen
                    .page()
                    .is_some_and(|(_, page)| page.lines != TEXT.lines().collect::<Vec<_>>())
            })
            .await;
            assert_eq!(page(window.screen()).lines, ["# Other"]);
            // Or a client keeps the text of the first one.
            assert_ne!(page(window.screen()).began(), tick);
            window.press(&["ctrl+o"]).await;
            sees(&mut window, "the first page again", |screen| {
                screen
                    .page()
                    .is_some_and(|(_, page)| page.lines.len() == 5 && page.at().line == 2)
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
        let other = beside("a.md");
        editors
            .home
            .call(&["editor", "page", &pane, "--to", "page"]);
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
