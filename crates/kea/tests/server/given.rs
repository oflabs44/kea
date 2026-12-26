//! The rows of the picker that Neovim, its language servers, and Git have.

use std::time::{Duration, Instant};

use kea_client::Wish;
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

use crate::editor::Editors;
use crate::knows::editors;
use crate::pictures::{Window, room};
use crate::streams::{block_on, open};
use crate::turns::on_each;

impl Editors {
    #[track_caller]
    fn picks(&self, words: &[&str]) -> Value {
        self.home.call(&[&["pick"], words].concat())
    }

    /// The file, the line, and the column of the cursor.
    fn stands(&self, pane: &str) -> (String, u64, u64) {
        let shown = self.home.call(&["editor", "show", pane]);
        let (file, cursor) = (&shown["editor"]["file"], &shown["editor"]["cursor"]);
        let name = file.as_str().unwrap().rsplit('/').next().unwrap();
        let at = |what: &str| cursor[what].as_u64().unwrap();
        (name.to_owned(), at("line"), at("column"))
    }

    /// The window goes on meanwhile.
    async fn until_at(&self, pane: &str, file: &str, line: u64, column: u64) {
        let wanted = (file.to_owned(), line, column);
        let until = Instant::now() + Duration::from_secs(10);
        while self.stands(pane) != wanted {
            assert!(
                Instant::now() < until,
                "{:?}, not {wanted:?}",
                self.stands(pane)
            );
            sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Types as the person at this window.
async fn types(window: &mut Window, text: &str) {
    let keys: Vec<_> = text.chars().map(|key| key.to_string()).collect();
    let keys: Vec<_> = (keys.iter())
        .map(|key| if key == " " { "space" } else { key })
        .collect();
    window.press(&keys).await;
}

#[track_caller]
fn wants_list(window: &mut Window) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let wish = timeout(Duration::from_secs(5), window.clipboard.next()).await;
        assert_eq!(wish, Ok(Some(Wish::List)), "{caller}");
    }
}

/// One field of each row.
fn all(picked: &Value, field: &str) -> Vec<Value> {
    let rows = picked["rows"].as_array().unwrap().iter();
    rows.map(|row| row[field].clone()).collect()
}

#[test]
fn a_list_of_neovim_opens_in_the_picker_and_goes_on_from_there() {
    on_each(|folder| {
        let editors = editors(folder);
        editors.file("a.pull", "bad\nü漢 bad\n");
        editors.file("b.pull", "bad\n");
        editors.file("c.txt", "no\nü漢 bad\nbad\n");
        let pane = editors.edit("shop/a.pull", &[]);
        block_on(async {
            let own = Some(room((60, 20), (100, 30)));
            let mut window = Window::attach(&open(&editors.home).await, &pane, own).await;
            window.press(&["l"]).await;
            let grep = "vimgrep /bad/ shop/a.pull shop/c.txt";
            let grep = grep.replace(
                "shop",
                &editors.home.path.join("shop").display().to_string(),
            );
            types(&mut window, &format!(":silent {grep} | copen")).await;
            window.press(&["enter"]).await;
            wants_list(&mut window).await;
            // The list covers nothing.
            assert_eq!(editors.stands(&pane).0, "a.pull");
            let list = editors.picks(&["list", &pane]);
            assert_eq!(all(&list, "line"), [1, 2, 2, 3]);
            assert_eq!(all(&list, "detail"), ["a.pull", "a.pull", "c.txt", "c.txt"]);
            assert_eq!(list["rows"][0]["recommended"], json!(true));
            assert_eq!(list["rows"][1]["column"], json!(4));

            // The column counts, although nobody had the file open.
            let row = &list["rows"][2];
            let [file, column] = [&row["file"], &row["column"]];
            let (file, column) = (file.as_str().unwrap(), column.to_string());
            let to = ["--line", "2", "--column", &column, "--row", "3", "--reuse"];
            editors
                .home
                .call(&[&["edit", &pane, file][..], &to].concat());
            editors.until_at(&pane, "c.txt", 2, 4).await;
            types(&mut window, ":cnext").await;
            window.press(&["enter"]).await;
            editors.until_at(&pane, "c.txt", 3, 1).await;
            window.press(&["ctrl+o", "ctrl+o"]).await;
            editors.until_at(&pane, "a.pull", 1, 1).await;

            // What a language server found: two places are a list, and one opens.
            window.press(&["g", "r", "r"]).await;
            wants_list(&mut window).await;
            let list = editors.picks(&["list", &pane]);
            assert_eq!(all(&list, "line"), [1, 2]);
            // The symbols are the location list of this window, and the quickfix list stays as it is.
            window.press(&["g", "O"]).await;
            wants_list(&mut window).await;
            let list = editors.picks(&["list", &pane, "--query", "inner"]);
            assert_eq!(list["total"], json!(1), "{list:#}");
            window.press(&["c", "c"]).await;
            types(&mut window, "good").await;
            window.press(&["esc", "j", "g", "r", "r"]).await;
            editors.until_at(&pane, "a.pull", 2, 4).await;
        });
    });
}
