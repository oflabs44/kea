//! The arguments of a function while one types them: which card a window gets, and what the language server is asked.

use std::fs;
use std::path::Path;
use std::time::Duration;

use kea_client::Connection;
use kea_nvim::card::{Card, Part};
use kea_nvim::screen::Screen;
use tokio::time::sleep;

use crate::card::{card, closes, sees, window};
use crate::editor::Editors;
use crate::pictures::Window;
use crate::streams::{block_on, open};
use crate::turns::on_each;

/// A language server that knows each function by its brackets. `many` has three forms, `late` takes its time, `long` has a
/// megabyte, and `alias` is another name of `own`. `Stop()` ends it.
const INIT: &str = r#"
Signs, Asked, Late = Signs or { '(', ',' }, 0, 600
local function help(params)
  Asked = Asked + 1
  vim.fn.writefile({ tostring(Asked) }, 'asked')
  local at = params.position
  local text = table.concat(vim.api.nvim_buf_get_lines(0, 0, at.line, false), ' ') .. ' '
  text = text .. vim.api.nvim_buf_get_lines(0, at.line, at.line + 1, false)[1]:sub(1, at.character)
  local open = {}
  for name, sign in text:gsub('"[^"]*"?', 'S'):gmatch('(%w*)([(),])') do
    if sign == '(' then
      open[#open + 1] = { name = name, at = 0 }
    elseif sign == ')' then
      open[#open] = nil
    elseif #open > 0 then
      open[#open].at = open[#open].at + 1
    end
  end
  local call = open[#open]
  if not call then
    return
  end
  local forms = {}
  for nth = 1, call.name == 'many' and 3 or 1 do
    local name = call.name == 'alias' and 'own' or call.name
    forms[nth] = { label = name .. '(a, b): ' .. nth .. (name == 'long' and ('w'):rep(1000000) or ''), parameters = {
      { label = 'a', documentation = 'The first.\n\nMore.' }, { label = { #name + 4, #name + 5 } } } }
  end
  return { signatures = forms, activeSignature = 0, activeParameter = call.at }, call.name == 'late' and Late
end
function Start(name, signs)
  vim.lsp.start({ name = name, root_dir = vim.fn.getcwd(), cmd = function(dispatchers)
    local id, has_ended = 0, false
    function Stop()
      has_ended = true
      dispatchers.on_exit(0, 0)
    end
    return {
      request = function(method, params, callback)
        if has_ended then
          return false
        end
        id = id + 1
        local this, result, late = id, vim.NIL, nil
        if method == 'initialize' then
          result = { capabilities = { signatureHelpProvider = { triggerCharacters = signs } } }
        elseif method == 'textDocument/signatureHelp' then
          result, late = help(params)
        end
        vim.defer_fn(function() callback(nil, result, this) end, late or 10)
        return true, this
      end,
      notify = function() return true end,
      is_closing = function() return has_ended end,
      terminate = function() end,
    }
  end })
end
vim.api.nvim_create_autocmd('FileType', { pattern = 'text', callback = function()
  Start('one', Signs)
end })
"#;

/// Runs this with a file of three empty lines, in both Neovims, in Insert mode in the second line.
fn typing(own: &str, test: impl AsyncFn(&Editors, &mut Window) + Sync) {
    on_each(|folder: &Path| {
        let editors = Editors::with_setup(folder, Some(&format!("{own}\n{INIT}")));
        fs::write(editors.home.path.join("shop/a.txt"), "\n\n\n").unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        block_on(async {
            let connection: Connection = open(&editors.home).await;
            let mut window = window(&connection, &pane).await;
            window.press(&["j", "i"]).await;
            test(&editors, &mut window).await;
        });
    });
}

/// How often somebody asked for a signature.
fn asked(editors: &Editors) -> String {
    let asked = fs::read_to_string(editors.home.path.join("shop/asked"));
    asked.unwrap_or_default().trim().to_owned()
}

async fn types(window: &mut Window, text: &str) {
    let keys: Vec<_> = text.chars().map(String::from).collect();
    let keys: Vec<_> = keys
        .iter()
        .map(|key| if key == " " { "space" } else { key })
        .collect();
    window.press(&keys).await;
}

/// The form, the argument in it, and its number with that of all forms.
fn call(card: &Card) -> Option<(&str, &str, (usize, usize))> {
    let [
        Part::Call {
            form,
            argument,
            nth,
            of,
            ..
        },
    ] = &card.parts[..]
    else {
        return None;
    };
    let argument = argument.as_ref().map_or("", |(_, at)| &form[at.clone()]);
    Some((form, argument, (*nth, *of)))
}

async fn shows(window: &mut Window, form: &str, argument: &str) -> Card {
    card(window, &format!("{form} at {argument}"), |card| {
        call(card).is_some_and(|(own, at, _)| own == form && at == argument)
    })
    .await
}

fn has(text: &str) -> impl Fn(&Screen) -> bool {
    move |screen| {
        let own = screen.pane().grid.and_then(|own| screen.grid(own));
        own.is_some_and(|grid| grid.text().iter().any(|row| row.trim_end().ends_with(text)))
    }
}

#[test]
fn it_follows_the_argument_into_other_calls_and_lines_and_goes_with_the_call() {
    typing("", async |editors, window| {
        types(window, "add(").await;
        let first = shows(window, "add(a, b): 1", "a").await;
        let Part::Call { about, .. } = &first.parts[0] else {
            panic!("{first:?}");
        };
        assert_eq!(about[0].text, "The first.");
        let before = asked(editors);
        types(window, "one").await;
        sees(window, "the letters", has("add(one")).await;
        window.settle().await;
        assert_eq!(asked(editors), before, "a letter asks nothing");
        types(window, ",").await;
        let second = shows(window, "add(a, b): 1", "b").await;
        assert_eq!(
            (second.number, second.rows, second.cols),
            (first.number, first.rows, first.cols)
        );
        types(window, "sub(").await;
        assert!(shows(window, "sub(a, b): 1", "a").await.cols.0 > first.cols.0);
        types(window, "\"(,)\"").await;
        shows(window, "sub(a, b): 1", "a").await;
        types(window, ")").await;
        assert_eq!(shows(window, "add(a, b): 1", "b").await.cols, first.cols);
        window.press(&["enter"]).await;
        let lower = card(window, "another line", |card| {
            card.rows.1 == card.rows.0 + 1
        })
        .await;
        assert_eq!(lower.rows.0, first.rows.0);
        types(window, ")").await;
        closes(window, "the end of the call").await;
        window.press(&["backspace", ","]).await;
        shows(window, "add(a, b): 1", "").await;
        window.press(&["up", "up"]).await;
        closes(window, "the cursor is elsewhere").await;
    });
}

#[test]
fn escape_leaves_insert_mode_at_once_and_that_call_stays_quiet() {
    typing("", async |_, window| {
        types(window, "add(").await;
        shows(window, "add(a, b): 1", "a").await;
        window.press(&["escape"]).await;
        closes(window, "Escape").await;
        sees(window, "Normal mode", |screen| screen.mode() == "normal").await;
        window.press(&["A", "x", ","]).await;
        sees(window, "the letters", has("add(x,")).await;
        window.settle().await;
        assert_eq!(window.screen().card(), None);
        types(window, "sub(").await;
        shows(window, "sub(a, b): 1", "a").await;
        // The text, a repeat, and an undo are as without it.
        window.press(&["escape", "o", "f", "(", "1", ","]).await;
        shows(window, "f(a, b): 1", "b").await;
        window.press(&["2", ")", "escape", "."]).await;
        sees(window, "it is there twice", |screen| {
            let own = screen.pane().grid.and_then(|own| screen.grid(own)).unwrap();
            own.text()
                .iter()
                .filter(|row| row.contains("f(1,2)"))
                .count()
                == 2
        })
        .await;
        window.press(&["u", "u"]).await;
        sees(window, "neither", |screen| !has("f(1,2)")(screen)).await;
    });
}

#[test]
fn ctrl_s_shows_it_by_hand_and_then_the_next_form() {
    let own = "Signs = {} vim.keymap.set('n', 'X', vim.lsp.buf.signature_help)";
    typing(own, async |_, window| {
        types(window, "many(").await;
        window.settle().await;
        assert_eq!(window.screen().card(), None, "the server names no sign");
        for (form, nth) in [("many(a, b): 1", 1), ("many(a, b): 2", 2)] {
            window.press(&["ctrl+s"]).await;
            assert_eq!(call(&shows(window, form, "a").await).unwrap().2, (nth, 3));
        }
        types(window, "x,").await;
        shows(window, "many(a, b): 2", "b").await;
        for form in ["many(a, b): 3", "many(a, b): 1"] {
            window.press(&["ctrl+s"]).await;
            shows(window, form, "b").await;
        }
        window.press(&["escape", "X"]).await;
        shows(window, "many(a, b): 1", "a").await;
    });
}

#[test]
fn an_old_answer_never_shows_and_no_key_waits_for_one() {
    typing("", async |editors, window| {
        types(window, "late(1").await;
        let first = shows(window, "late(a, b): 1", "a").await;
        window.press(&[",", "2"]).await;
        // It would name the wrong one until the server answers.
        closes(window, "the server thinks").await;
        assert!(has("late(1,2")(window.screen()));
        assert_eq!(shows(window, "late(a, b): 1", "b").await.cols, first.cols);
        types(window, ") late(").await;
        window.press(&["escape"]).await;
        sleep(Duration::from_millis(800)).await;
        window.settle().await;
        assert_eq!(window.screen().card(), None);
        // A long text with calls that are all over.
        let before = asked(editors);
        window
            .command("call nvim_paste(repeat(\"f(1, g(2))\\n\", 300), v:true, -1)")
            .await;
        window.settle().await;
        assert_eq!(asked(editors), before);
    });
}

#[test]
fn the_first_server_that_knows_the_call_gives_the_card() {
    typing("", async |editors, window| {
        window.command("lua Start('two', { '(' })").await;
        window.settle().await;
        window.press(&["i"]).await;
        types(window, "add(").await;
        shows(window, "add(a, b): 1", "a").await;
        window.settle().await;
        assert_eq!(asked(editors), "2");
        types(window, "x,").await;
        shows(window, "add(a, b): 1", "b").await;
        assert_eq!(asked(editors), "3");
    });
}

#[test]
fn without_its_group_it_comes_only_by_hand() {
    let own = "vim.api.nvim_del_augroup_by_name('kea_signature')";
    typing(own, async |editors, window| {
        types(window, "add(").await;
        window.settle().await;
        assert_eq!(asked(editors), "");
        window.press(&["ctrl+s"]).await;
        shows(window, "add(a, b): 1", "a").await;
        types(window, "x,").await;
        shows(window, "add(a, b): 1", "b").await;
    });
}

#[test]
fn a_snippet_has_it_at_each_place_and_only_escape_silences_a_call() {
    let own =
        "vim.keymap.set('i', '!', function() vim.snippet.expand('add(${1:one}, ${2:two})$0') end)";
    typing(own, async |_, window| {
        types(window, "!").await;
        shows(window, "add(a, b): 1", "a").await;
        types(window, "x").await;
        window.press(&["tab"]).await;
        shows(window, "add(a, b): 1", "b").await;
        window.press(&["y", "tab"]).await;
        closes(window, "the end of the snippet").await;
        types(window, " sub(").await;
        shows(window, "sub(a, b): 1", "a").await;
        window.press(&["ctrl+o"]).await;
        closes(window, "one key in Normal mode").await;
        window.press(&["$", "1", ","]).await;
        shows(window, "sub(a, b): 1", "b").await;
    });
}

#[test]
fn a_call_by_another_name_stays_quiet_after_escape_too() {
    typing("", async |_, window| {
        types(window, "alias(").await;
        let first = shows(window, "own(a, b): 1", "a").await;
        types(window, "one,").await;
        assert_eq!(shows(window, "own(a, b): 1", "b").await.cols, first.cols);
        window.press(&["escape", "A", "x", ","]).await;
        sees(window, "the letters", has("alias(one,x,")).await;
        window.settle().await;
        assert_eq!(window.screen().card(), None);
    });
}

#[test]
fn it_comes_back_with_the_language_server_and_a_megabyte_is_cut() {
    let own = "vim.keymap.set('i', '!', function() Stop() end) \
        vim.keymap.set('i', '?', function() Start('one', Signs) end)";
    typing(own, async |_, window| {
        types(window, "add(").await;
        shows(window, "add(a, b): 1", "a").await;
        types(window, "!1,").await;
        closes(window, "nobody knows it").await;
        types(window, "?").await;
        window.settle().await;
        types(window, ") long(").await;
        let long = card(window, "a long one", |card| {
            card.parts[0].plain().starts_with("long(")
        })
        .await;
        assert!(call(&long).unwrap().0.len() < 5000);
    });
}
