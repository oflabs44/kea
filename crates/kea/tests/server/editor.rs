//! Editor panes, with each real Neovim that this machine has. Text that is not saved is the one thing
//! that must never be lost, so most of these type some and then take something away.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use kea_protocol::client::{Ask, RequestId};
use kea_protocol::state::{Content, Life, PaneId};
use kea_protocol::text::Text;
use serde_json::{Value, json};

use crate::client::{Client, Home, Server, Way, copy_program, eventually};
use crate::screens::signal;

/// What makes a row hard to draw again: numbers that change with the cursor, signs, and a line of
/// the cursor with a background of its own.
pub const SETUP: &str = "set number relativenumber cursorline signcolumn=yes\n\
                     let g:clients = len(nvim_list_uis())\n";

/// The folder of each Neovim that is new enough, one for each version. A machine without one fails,
/// unless somebody says so, so that nobody thinks that it was tested.
pub fn neovims() -> Vec<PathBuf> {
    const SKIP: &str = "KEA_TEST_NO_NEOVIM";
    if std::env::var_os(SKIP).is_some_and(|no| no == "1") {
        // Not `eprintln!`, which the test harness keeps to itself.
        let said = format!("NOT TESTED with Neovim, because of {SKIP}\n");
        std::io::stderr().write_all(said.as_bytes()).unwrap();
        return Vec::new();
    }
    let path = std::env::var_os("PATH").unwrap();
    let mut versions = Vec::new();
    let mut found = Vec::new();
    for folder in std::env::split_paths(&path) {
        // A shim of mise starts another one of these.
        if folder.ends_with("mise/shims") {
            continue;
        }
        let Ok(out) = Command::new(folder.join("nvim")).arg("--version").output() else {
            continue;
        };
        let version = String::from_utf8_lossy(&out.stdout);
        let version = version.lines().next().unwrap_or_default().to_owned();
        let minor = version
            .strip_prefix("NVIM v0.")
            .and_then(|v| v.split('.').next()?.parse().ok());
        if minor.is_some_and(|minor: u32| minor >= 12) && !versions.contains(&version) {
            versions.push(version);
            found.push(folder);
        }
    }
    assert!(
        !found.is_empty(),
        "there is no Neovim 0.12 or newer on the PATH. Set {SKIP}=1 to test without it"
    );
    found
}

/// A server whose login shell finds the Neovim in `folder`, and only the setup of this test. What the
/// login shell sets is what Neovim gets, so no folder of the person is in it.
pub struct Editors {
    pub home: Home,
    pub server: Option<Server>,
    /// The empty pane beside which files open.
    pub first: String,
}

/// Where the person's own setup for Kea's Neovim is.
pub fn setup_folder(home: &Home) -> PathBuf {
    home.path
        .join(format!("config/kea-{}/nvim", home.profile()))
}

impl Editors {
    pub fn new(folder: &Path) -> Editors {
        Editors::in_home(Home::with_workers(Way::Session), folder)
    }

    pub fn in_home(home: Home, folder: &Path) -> Editors {
        let at = home.path.display();
        let shell = home.path.join("login");
        let script = format!(
            "#!/bin/sh\nexport PATH='{at}/bin:{}:/usr/bin:/bin' HOME='{at}' XDG_CONFIG_HOME='{at}/config' \
             XDG_DATA_HOME='{at}/data' XDG_STATE_HOME='{at}/state' XDG_CACHE_HOME='{at}/cache'\n\
             for last; do :; done\nexec /bin/sh -c \"$last\"\n",
            folder.display()
        );
        fs::write(&shell, script).unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
        let setup = setup_folder(&home);
        fs::create_dir_all(&setup).unwrap();
        fs::write(setup.join("init.vim"), SETUP).unwrap();
        fs::create_dir(home.path.join("shop")).unwrap();
        let lines: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        fs::write(home.path.join("shop/a.txt"), &lines).unwrap();
        fs::write(home.path.join("shop/b.txt"), "other\n").unwrap();
        let mut editors = Editors {
            home,
            server: None,
            first: String::new(),
        };
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        editors
            .home
            .call(&["project", "new", "--local", "shop", "--folder", "shop"]);
        let tab = editors.home.call(&["tab", "new", "shop"]);
        editors.first = tab["pane"].to_string();
        editors
    }

    pub fn serve(&mut self, binary: impl AsRef<std::ffi::OsStr>) {
        // Without the environment of the login shell, each new pane gives a notice, and these tests are
        // about something else. A server asks again only when a program starts, so this takes another one.
        eventually("a server has the login environment", || {
            let mut kea = self.home.command(&binary);
            kea.arg("serve").env("SHELL", self.home.path.join("login"));
            let server = Server::start(kea, self.home.socket());
            let has_login = server.has_login();
            self.server = has_login.then_some(server);
            has_login
        });
    }

    /// The login shell of the next server hangs once, and then waits for the file `go`. Then it has `more` too.
    pub fn serve_with_slow_login(&mut self, folder: &Path, more: &str) {
        let login = self.home.path.join("login");
        let script = fs::read_to_string(&login).unwrap();
        let at = self.home.path.display();
        let slow = format!(
            "#!/bin/sh\nmkdir '{at}/first' 2>/dev/null && exec sleep 600\n\
             until [ -e '{at}/go' ]; do sleep 0.02; done\n{more}\n"
        );
        fs::write(&login, script.replacen("#!/bin/sh\n", &slow, 1)).unwrap();
        let mut kea = self.home.command(env!("CARGO_BIN_EXE_kea"));
        kea.arg("serve").env("SHELL", login);
        kea.env("PATH", format!("{}:/usr/bin:/bin", folder.display()));
        kea.env("XDG_CONFIG_HOME", self.home.path.join("config"));
        kea.env("KEA_LOGIN_LIMIT", "1000");
        self.server = Some(Server::start(kea, self.home.socket()));
    }

    pub fn kill_server(&mut self) {
        self.server.take().unwrap().kill();
    }

    pub fn edit(&self, file: &str, more: &[&str]) -> String {
        let args = [&["edit", &self.first, file], more].concat();
        self.home.call(&args)["pane"].to_string()
    }

    pub fn press(&self, pane: &str, keys: &[&str]) {
        self.home.call(&[&["pane", "press", pane], keys].concat());
    }

    /// Answers the question that is open in the pane.
    pub fn answer(&self, pane: &str, answer: &str) {
        let shown = self.home.call(&["editor", "show", pane]);
        let number = shown["editor"]["question"]["number"].to_string();
        (self.home).call(&["editor", "answer", pane, &number, answer]);
    }

    /// Presses the keys of a text one by one.
    pub fn type_text(&self, pane: &str, text: &str) {
        let keys: Vec<_> = (text.chars())
            .map(|key| match key {
                ' ' => "space".to_owned(),
                key => key.to_string(),
            })
            .collect();
        let keys: Vec<_> = keys.iter().map(String::as_str).collect();
        self.press(pane, &keys);
    }

    /// What an expression of Lua gives in the Neovim of a pane, as text.
    pub fn lua(&self, pane: &str, expression: &str) -> String {
        let out = self.home.path.join("said.txt");
        let _ = fs::remove_file(&out);
        let write = format!(
            ":lua vim.fn.writefile({{tostring({expression}), 'end'}}, '{}')",
            out.display()
        );
        self.type_text(pane, &write);
        self.press(pane, &["enter"]);
        let mut said = String::new();
        eventually("Neovim said it", || {
            said = fs::read_to_string(&out).unwrap_or_default();
            said.ends_with("end\n")
        });
        said.trim_end_matches("end\n").trim_end().to_owned()
    }

    /// The setup of the person, before the first Neovim starts.
    pub fn with_setup(folder: &Path, init: Option<&str>) -> Editors {
        let editors = Editors::new(folder);
        let setup = setup_folder(&editors.home);
        fs::remove_file(setup.join("init.vim")).unwrap();
        if let Some(init) = init {
            fs::write(setup.join("init.lua"), init).unwrap();
        }
        editors
    }

    /// How many panes the project has.
    fn panes(&self) -> usize {
        let project = &self.home.client().state().projects[0];
        super::panes(&project.tabs[0].layout, None).len() + project.hidden.len()
    }

    pub fn capture(&self, pane: &str) -> Value {
        self.home.call(&["capture", pane])
    }

    /// The same while Neovim waits for a key, which is said beside it.
    pub fn capture_waiting(&self, pane: &str) -> Value {
        let out = self.home.kea(&["capture", pane, "--json"]);
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// Opens the long file, and changes it in the middle, still in Insert mode.
    fn changed(&self) -> String {
        let pane = self.edit("shop/a.txt", &["--line", "50"]);
        self.press(&pane, &["i", "h", "i", "<", "space"]);
        self.home
            .call(&["pane", "send", &pane, "pasted <b>\nzwei ü 漢字 "]);
        pane
    }

    /// All of the buffer. It is written to another file, so the first one stays unsaved.
    fn buffer(&self, pane: &str) -> String {
        let copy = self.home.path.join("copy.txt");
        let _ = fs::remove_file(&copy);
        self.press(pane, &["escape"]);
        self.type_text(pane, &format!(":write {}", copy.display()));
        self.press(pane, &["enter"]);
        eventually("the copy is there", || {
            fs::read_to_string(&copy).is_ok_and(|text| text.ends_with("line 100\n"))
        });
        fs::read_to_string(copy).unwrap()
    }

    /// What [`Editors::changed`] typed is in the buffer, and only there.
    fn has_the_change(&self, pane: &str) {
        let buffer = self.buffer(pane);
        let lines: Vec<_> = buffer.lines().collect();
        assert_eq!(lines.len(), 101);
        assert_eq!(
            lines[48..52],
            [
                "line 49",
                "hi< pasted <b>",
                "zwei ü 漢字 line 50",
                "line 51"
            ]
        );
        let file = fs::read_to_string(self.home.path.join("shop/a.txt")).unwrap();
        assert!(!file.contains("pasted"));
    }
}

pub fn rows(captured: &Value) -> Vec<&str> {
    let rows = captured["screen"].as_array().unwrap();
    rows.iter().map(|row| row.as_str().unwrap()).collect()
}

#[test]
fn unsaved_text_outlives_the_server_and_its_update() {
    for folder in neovims() {
        let mut editors = Editors::new(&folder);
        let pane = editors.changed();
        let before = editors.capture(&pane);
        assert_eq!(
            (before["mode"].as_str(), rows(&before).len()),
            (Some("insert"), 24)
        );
        assert!(
            rows(&before)
                .iter()
                .any(|row| row.ends_with("zwei ü 漢字 line 50")),
            "{before:#}"
        );

        editors.kill_server();
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        assert_eq!(
            editors.capture(&pane),
            before,
            "after a crash of the server"
        );

        // An update puts another file in the place of the old one.
        let newer = editors.home.path.join("newer/kea");
        fs::create_dir(newer.parent().unwrap()).unwrap();
        copy_program(env!("CARGO_BIN_EXE_kea"), &newer);
        editors.home.call(&["server", "stop"]);
        editors.server.take().unwrap().process.wait().unwrap();
        editors.serve(&newer);
        assert_eq!(editors.capture(&pane), before, "after an update");
        editors.has_the_change(&pane);
    }
}

#[test]
fn unsaved_text_outlives_a_lost_client() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.changed();
        let before = editors.capture(&pane);
        // It is gone before the answer, as with a lost line.
        let mut client = editors.home.client();
        let id: u64 = pane.parse().unwrap();
        let Value::Object(args) = json!({ "pane": id, "keys": ["left", "right"] }) else {
            unreachable!()
        };
        let command = "pane.press".to_owned();
        let ask = Ask::CallCommand { command, args };
        client.send(&ask.encode(&RequestId::Number(1)).unwrap());
        drop(client);
        assert_eq!(rows(&editors.capture(&pane)), rows(&before));
        editors.has_the_change(&pane);
    }
}

#[test]
fn a_pane_with_unsaved_text_is_hidden_and_never_ended() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.changed();
        let before = editors.capture(&pane);
        let closed = editors.home.call(&["pane", "close", &pane]);
        assert_eq!(closed["closed"], "hidden");
        assert_eq!(editors.capture(&pane), before);
        let (_, reason, _) = editors.home.fails(&["pane", "end", &pane]);
        assert_eq!(reason, "unsaved");
        editors.home.call(&["pane", "show", &pane]);
        assert_eq!(editors.capture(&pane), before);
        editors.has_the_change(&pane);

        // Another pane of the same Neovim closes, and this one is still not the last.
        let other = editors.edit("shop/b.txt", &[]);
        let closed = editors.home.call(&["pane", "close", &other]);
        assert_eq!(closed["closed"], "ended");
        assert!(
            rows(&editors.capture(&pane))
                .iter()
                .any(|row| row.contains("pasted"))
        );

        // Nothing is unsaved any more, so it ends, and Neovim and the worker with it.
        editors.press(&pane, &["escape", ":", "w", "enter"]);
        let closed = editors.home.call(&["pane", "close", &pane]);
        assert_eq!(closed["closed"], "ended");
        eventually("the worker is gone", || {
            let workers = editors.home.call(&["worker", "list"]);
            workers["workers"].as_array().unwrap().is_empty()
        });
    }
}

#[test]
fn a_neovim_that_was_killed_leaves_its_pane_and_a_swap_file() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.changed();
        let state = editors.home.client().state();
        let running = state.projects[0].tabs[0].layout.clone();
        let editor = (super::panes(&running, None).into_iter())
            .find_map(|pane| match &pane.content {
                Content::Editor(editor) => Some(editor.clone()),
                _ => None,
            })
            .unwrap();
        let Life::Running { pid } = editor.state else {
            panic!("{editor:?}")
        };
        let shop = fs::canonicalize(editors.home.path.join("shop")).unwrap();
        assert_eq!(
            editor.root,
            // The command line made it whole with its working folder, and the system gives that as a real path.
            Some(Text::from(shop.into_os_string()))
        );
        assert!(
            Command::new("kill")
                .arg(pid.to_string())
                .status()
                .unwrap()
                .success()
        );
        eventually("the server knows it", || {
            let out = editors.home.kea(&["capture", &pane, "--json"]);
            String::from_utf8_lossy(&out.stderr).contains("swap file")
        });
        let out = editors.home.kea(&["edit", &editors.first, "shop/a.txt"]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && said.contains("swap file"), "{said}");
        let again = String::from_utf8(out.stdout).unwrap();
        let again = again.trim().strip_prefix("pane: ").unwrap();
        for key in [
            ":", "r", "e", "c", "o", "v", "e", "r", "!", "enter", "enter",
        ] {
            editors.press(again, &[key]);
        }
        eventually("the text is there again", || {
            editors.press(again, &["enter"]);
            let captured = editors.capture(again);
            rows(&captured).iter().any(|row| row.contains("pasted <b>"))
        });
    }
}

/// The worker ends with its last program, here the killed Neovim. A new one can be asked for just before
/// that. The disk holds both at the moment that counts: first the end, then the start.
#[test]
fn a_file_opens_while_the_worker_of_a_killed_neovim_ends() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        let mut client = editors.home.client();
        let workers = |client: &mut Client| client.state().workers.len();
        let lives = |client: &mut Client| -> Vec<Life> {
            let state = client.state();
            (super::panes(&state.projects[0].tabs[0].layout, None).into_iter())
                .filter_map(|pane| match &pane.content {
                    Content::Editor(editor) => Some(editor.state),
                    _ => None,
                })
                .collect()
        };
        let [Life::Running { pid }] = lives(&mut client)[..] else {
            panic!("pane {pane} does not run")
        };

        let (new, end_waits) = editors.home.stop_disk();
        signal(&pid.to_string(), "-KILL");
        eventually("the server knows it", || {
            matches!(lives(&mut client)[..], [Life::Ended(_)])
        });
        let mut edit = editors.home.command(env!("CARGO_BIN_EXE_kea"));
        edit.args(["edit", &editors.first, "shop/b.txt"]);
        let edit = edit.stdout(Stdio::piped()).stderr(Stdio::piped());
        let edit = edit.spawn().unwrap();
        eventually("the new one is to start", || {
            lives(&mut client).contains(&Life::Starting)
        });
        assert_eq!(workers(&mut client), 1);

        // The end goes on, and the start still waits.
        fs::remove_file(new).unwrap();
        fs::remove_file(editors.home.path.join("full")).unwrap();
        let (new, start_waits) = editors.home.stop_disk();
        drop(end_waits);
        eventually("the worker is gone", || workers(&mut client) == 0);
        fs::remove_file(new).unwrap();
        drop(start_waits);

        let out = edit.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{said}");
    }
}

#[test]
fn a_window_that_neovim_opens_covers_its_pane() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let (a, b) = (
            editors.edit("shop/a.txt", &[]),
            editors.edit("shop/b.txt", &[]),
        );
        editors.home.call(&["pane", "set-size", &b, "300", "90"]);
        let size = |captured: &Value| (captured["cols"].as_u64(), captured["rows"].as_u64());
        assert_eq!(size(&editors.capture(&b)), (Some(300), Some(90)));
        let type_all = |keys: &str| {
            for key in keys.chars() {
                editors.press(&b, &[&key.to_string()]);
            }
            editors.press(&b, &["enter"]);
        };
        let has = |pane: &str, text: &str| {
            let captured = editors.capture(pane);
            rows(&captured).iter().any(|row| row.contains(text))
        };
        type_all(":new | setlocal buftype=nofile | call setline(1, 'covers')");
        eventually("the list is in the pane", || has(&b, "covers"));
        assert_eq!(size(&editors.capture(&b)), (Some(300), Some(90)));
        assert!(has(&a, "line 1"));
        type_all(":q");
        eventually("the file is there again", || has(&b, "other"));

        // The rest of a command, which stops everything else.
        editors.press(&b, &["g"]);
        let waiting = editors.home.kea(&["capture", &b, "--json"]);
        assert!(String::from_utf8_lossy(&waiting.stderr).contains("waits for a key"));
        let (_, reason, _) = editors.home.fails(&["pane", "send", &b, "lost?"]);
        assert_eq!(reason, "no_answer");
        editors.press(&b, &["escape"]);
        assert!(!has(&b, "lost?"));

        // A key in a paste is none, also for a program in a terminal of Neovim's own.
        type_all(":execute 'terminal cat -v'");
        editors.press(&b, &["i"]);
        editors
            .home
            .call(&["pane", "send", &b, "a\u{3}b\u{1b}c", "--enter"]);
        eventually("the text is there, without its keys", || has(&b, "a b c"));
        let closed = editors.home.call(&["pane", "close", &b]);
        assert_eq!(closed["closed"], "hidden", "its program runs");
        editors.home.call(&["pane", "show", &b]);
        editors.press(&b, &["ctrl+c"]);
        eventually("the program has ended", || has(&b, "Process exited"));
        // Neovim closes the window of such a terminal at the next key.
        editors.press(&b, &["enter"]);
        let shown = || {
            editors.home.client().state().projects[0].tabs[0]
                .layout
                .clone()
        };
        eventually("the pane goes with its last window", || {
            super::panes(&shown(), None).len() == 2
        });
        assert!(has(&a, "line 1"));
    }
}

#[test]
fn the_setup_sees_a_client_when_it_runs() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/b.txt", &[]);
        editors.press(
            &pane,
            &[
                "i", "ctrl+r", "=", "g", ":", "c", "l", "i", "e", "n", "t", "s",
            ],
        );
        editors.press(&pane, &["enter"]);
        let captured = editors.capture(&pane);
        assert!(rows(&captured)[0].ends_with("1other"), "{captured:#}");
    }
}

#[test]
fn an_old_neovim_or_none_is_refused_in_a_sentence() {
    let folder = std::env::temp_dir().join(format!("kea-old-nvim-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let program = folder.join("nvim");
    fs::write(&program, "#!/bin/sh\necho NVIM v0.11.4\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let editors = Editors::new(&folder);
    let (_, reason, why) = editors.home.fails(&["edit", &editors.first, "shop/a.txt"]);
    assert_eq!(reason, "command");
    assert!(
        why.contains("NVIM v0.11.4") && why.contains("0.12 or newer"),
        "{why}"
    );
    fs::remove_file(&program).unwrap();
    fs::remove_dir(&folder).unwrap();
    // `/usr/bin` can have one, and then there is nothing to refuse.
    if !Path::new("/usr/bin/nvim").exists() && !Path::new("/bin/nvim").exists() {
        let (_, reason, why) = editors.home.fails(&["edit", &editors.first, "shop/a.txt"]);
        assert!(
            reason == "command" && why.contains("there is no 'nvim'"),
            "{why}"
        );
    }
    let project = editors.home.call(&["project", "show", "shop"]);
    assert_eq!(
        project["project"]["tabs"][0]["layout"]["pane"]["content"],
        "empty"
    );
}

#[test]
fn a_file_that_does_not_open_leaves_no_pane_that_stays_for_ever() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        editors.press(&pane, &["g"]);
        let (_, reason, _) = (editors.home).fails(&["edit", &editors.first, "shop/b.txt"]);
        assert_eq!((reason.as_str(), editors.panes()), ("no_answer", 2));
        editors.press(&pane, &["escape"]);
        editors.edit("shop/b.txt", &[]);
        assert_eq!(editors.panes(), 3);

        // This one asks first, and fails only then, when nobody waits for it any more.
        let asks = "autocmd BufReadPre c.txt call getchar() | throw 'no'";
        editors.type_text(&pane, &format!(":{asks}"));
        editors.press(&pane, &["enter"]);
        fs::write(editors.home.path.join("shop/c.txt"), "more\n").unwrap();
        let (_, reason, why) = (editors.home).fails(&["edit", &editors.first, "shop/c.txt"]);
        assert_eq!((reason.as_str(), editors.panes()), ("no_answer", 4));
        assert!(why.contains("is to open in pane"), "{why}");
        editors.press(&pane, &["x"]);
        eventually("the pane has gone", || editors.panes() == 3);
    }
}

#[test]
fn a_half_typed_command_outlives_the_server() {
    for folder in neovims() {
        let mut editors = Editors::new(&folder);
        let pane = editors.changed();
        editors.press(&pane, &["escape"]);
        let before = editors.capture(&pane);
        // `q:` is the window with the last commands. The others ask something.
        for (keys, more, end) in [
            (":set nu", None, "escape"),
            ("q:", None, "ctrl+c"),
            (":call input('name? ')", Some("enter"), "escape"),
            (":call getchar()", Some("enter"), "x"),
            (":call confirm('sure?')", Some("enter"), "enter"),
        ] {
            editors.type_text(&pane, keys);
            if let Some(more) = more {
                editors.press(&pane, &[more]);
            }
            let asks = editors.capture_waiting(&pane);
            assert!(keys == "q:" || rows(&asks) == rows(&before), "{keys}");
            editors.kill_server();
            editors.serve(env!("CARGO_BIN_EXE_kea"));
            let waiting = editors.capture_waiting(&pane);
            // Neovim draws behind a `confirm()`, and has nothing to say then.
            let draws = rows(&waiting) == rows(&before);
            assert!(draws || waiting["waits"].is_array(), "{keys}: {waiting:#}");
            editors.press(&pane, &[end]);
            if keys == "q:" {
                // It left the window, and the command is still there.
                editors.press(&pane, &["escape"]);
            }
            eventually("Neovim draws again", || {
                editors.capture_waiting(&pane)["waits"].is_null()
            });
            assert_eq!(editors.capture(&pane), before, "after {keys}");
        }
        editors.has_the_change(&pane);
    }
}

#[test]
fn a_stuck_neovim_holds_up_no_key_for_ever() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        editors.type_text(&pane, ":lua while true do end");
        editors.press(&pane, &["enter"]);
        let (_, reason, _) = editors.home.fails(&["pane", "press", &pane, "x"]);
        assert_eq!(reason, "no_answer");
    }
}

#[test]
fn the_end_of_a_worker_loses_no_text_of_a_neovim_without_a_pane() {
    for folder in neovims() {
        let mut editors = Editors::new(&folder);
        editors.changed();
        editors.kill_server();
        fs::remove_file(editors.home.state_file()).unwrap();
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        let workers = editors.home.call(&["worker", "list"]);
        let worker = workers["workers"][0]["id"].as_str().unwrap();
        let (_, reason, why) = editors.home.fails(&["worker", "end", worker]);
        assert_eq!(reason, "unsaved", "{why}");
        // What it says works.
        let (_, save) = why.split_once("nvim --server ").unwrap();
        let (save, _) = save.split_once(". To drop").unwrap();
        let nvim = folder.join("nvim");
        let saved = (editors.home.command("/bin/sh"))
            .args(["-c", &format!("'{}' --server {save}", nvim.display())])
            .output()
            .unwrap();
        assert!(saved.status.success(), "{saved:?}");
        let file = fs::read_to_string(editors.home.path.join("shop/a.txt")).unwrap();
        assert!(file.contains("hi< pasted <b>"));
        editors.home.call(&["worker", "end", worker]);
    }
}

#[test]
fn a_file_with_unsaved_text_opens_again_at_the_line() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let first = editors.changed();
        let second = editors.edit("shop/a.txt", &["--line", "90"]);
        let captured = editors.capture(&second);
        let row = usize::try_from(captured["cursor_row"].as_u64().unwrap()).unwrap();
        // One more, because the paste made two lines of one. The rows count from 1.
        assert!(
            rows(&captured)[row - 1].ends_with("line 89"),
            "{captured:#}"
        );
        editors.has_the_change(&first);
        let (_, _, why) =
            (editors.home).fails(&["edit", &editors.first, "shop/a.txt", "--line", "0"]);
        assert_eq!(why, "`line` counts from 1");
    }
}

/// The text of a terminal is from others, and so is a project that somebody cloned.
#[test]
fn a_link_to_a_text_opens_it_at_its_place_and_runs_nothing_of_it() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let shop = editors.home.path.join("shop");
        let ran = editors.home.path.join("ran");
        let runs = format!("call writefile([], '{}')", ran.display());
        fs::write(shop.join(".nvim.lua"), format!("vim.cmd([[{runs}]])")).unwrap();
        fs::write(shop.join(".exrc"), &runs).unwrap();
        let bad = format!(
            "# vim: set foldexpr=writefile([],'{}') foldmethod=expr:\n",
            ran.display()
        );
        let script = format!("#!/bin/sh\ntouch '{}'\n{bad}", ran.display());
        fs::write(shop.join("run.sh"), script).unwrap();
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(shop.join("run.sh"), mode).unwrap();
        fs::write(shop.join("plan.pdf"), "%PDF-1.7\n").unwrap();
        let open = |target: &str, more: &[&str]| {
            let args = ["link", "open", target, "--from", &editors.first];
            editors.home.call(&[&args, more].concat())
        };
        let opened = open(shop.join("run.sh:2:3").to_str().unwrap(), &[]);
        let captured = editors.capture(&opened["pane"].to_string());
        let row = captured["cursor_row"].as_u64().unwrap() as usize;
        assert!(rows(&captured)[row - 1].contains("touch"), "{captured:#}");
        assert!(opened["tab"].is_u64(), "{opened}");
        assert!(!ran.exists());
        // From the folder of the shell, with a line.
        let mut kea = editors.home.command(env!("CARGO_BIN_EXE_kea"));
        kea.args(["link", "open", "a.txt:3", "--from", &editors.first]);
        assert!(kea.current_dir(&shop).status().unwrap().success());
        // From one of the folders, as the window asks for a click.
        let folders = ["--ask", "--folders", shop.to_str().unwrap()];
        let asked = open("plan.pdf", &folders);
        assert_eq!(asked["is"], "other");
        assert_eq!(asked["file"], shop.join("plan.pdf").to_str().unwrap());
        assert!(open("a.txt:3", &folders)["pane"].is_u64());
    }
}

#[test]
fn a_neovim_that_outlives_its_worker_can_still_be_saved() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.changed();
        let worker = editors.home.call(&["worker", "list"])["workers"][0]["id"].clone();
        let mark = format!(
            "{}/w/{}",
            editors.home.folder().display(),
            worker.as_str().unwrap()
        );
        // Not its Neovim, which also has the folder in its arguments.
        let killed = Command::new("pkill")
            .args(["-KILL", "-f", &format!("worker --state {mark}")])
            .status();
        assert!(killed.unwrap().success());
        let mut why = String::new();
        eventually("the server knows it", || {
            let out = editors.home.kea(&["capture", &pane]);
            why = String::from_utf8_lossy(&out.stderr).into_owned();
            why.contains("still runs")
        });
        let (_, save) = why.split_once("nvim --server ").unwrap();
        let saved = (editors.home.command("/bin/sh"))
            .args([
                "-c",
                &format!("'{}/nvim' --server {save}", folder.display()),
            ])
            .output()
            .unwrap();
        assert!(saved.status.success(), "{saved:?}");
        let file = fs::read_to_string(editors.home.path.join("shop/a.txt")).unwrap();
        assert!(file.contains("hi< pasted <b>"));
    }
}

#[test]
fn a_neovim_with_hidden_text_outlives_a_file_that_does_not_open() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        // The window of the first pane goes while the second file opens, and then that fails.
        let fails = "autocmd BufReadPre b.txt call nvim_win_hide(1000) | throw 'no'";
        editors.type_text(&pane, &format!(":{fails}"));
        editors.press(&pane, &["enter", "i", "x", "escape"]);
        let (_, _, why) = editors.home.fails(&["edit", &editors.first, "shop/b.txt"]);
        assert!(why.contains("hidden pane"), "{why}");
        let hidden = why.rsplit(' ').next().unwrap();
        editors.type_text(hidden, ":wall");
        editors.press(hidden, &["enter"]);
        eventually("the text is saved", || {
            let file = fs::read_to_string(editors.home.path.join("shop/a.txt"));
            file.is_ok_and(|text| text.starts_with("xline 1"))
        });
    }
}

#[test]
fn keys_that_nobody_waits_for_arrive_in_order() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/b.txt", &[]);
        editors.press(&pane, &["i"]);
        let id: u64 = pane.parse().unwrap();
        let mut client = editors.home.client();
        // A paste takes longer than a key, so one that does not wait for its turn comes too late.
        for n in 0..200 {
            let (command, args) = match n % 2 {
                0 => ("pane.send", json!({ "pane": id, "text": format!("{n} ") })),
                _ => {
                    let keys = n.to_string();
                    let keys = keys.chars().map(String::from).chain(["space".to_owned()]);
                    let keys: Vec<_> = keys.collect();
                    ("pane.press", json!({ "pane": id, "keys": keys }))
                }
            };
            let Value::Object(args) = args else {
                unreachable!()
            };
            let command = command.to_owned();
            let ask = Ask::CallCommand { command, args };
            client.send(&ask.encode(&RequestId::Number(n)).unwrap());
        }
        for _ in 0..200 {
            client.next().unwrap();
        }
        let text: String = (0..200).map(|n| format!("{n} ")).collect();
        editors.press(&pane, &["escape"]);
        editors.type_text(&pane, ":w");
        editors.press(&pane, &["enter"]);
        eventually("the file is saved", || {
            // Neovim replaces the file, so for a moment there can be none, or only a part.
            let file = fs::read_to_string(editors.home.path.join("shop/b.txt"));
            file.is_ok_and(|text| text.len() > "other\n".len() && text.ends_with("other\n"))
        });
        let file = fs::read_to_string(editors.home.path.join("shop/b.txt")).unwrap();
        assert_eq!(file, format!("{text}other\n"));
    }
}

#[test]
fn a_question_of_the_setup_is_shown_and_can_be_answered() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let setup = setup_folder(&editors.home).join("init.vim");
        fs::write(setup, "let g:name = input('Your name? ')\n").unwrap();
        let (_, reason, why) = (editors.home).fails(&["edit", &editors.first, "shop/b.txt"]);
        assert_eq!(reason, "no_answer");
        let pane = why.rsplit(' ').next().unwrap();
        let waiting = editors.capture_waiting(pane);
        assert!(
            waiting["waits"].to_string().contains("Your name?"),
            "{waiting:#}"
        );
        editors.type_text(pane, "ada");
        editors.press(pane, &["enter"]);
        eventually("the file is open", || {
            let captured = editors.capture_waiting(pane);
            captured["waits"].is_null() && rows(&captured)[0].ends_with("other")
        });
    }
}

#[test]
fn a_folder_with_two_names_has_one_neovim() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        // A project has the real folder, and `link` is another name of it.
        let home = fs::canonicalize(&editors.home.path).unwrap();
        std::os::unix::fs::symlink(home.join("shop"), home.join("link")).unwrap();
        fs::create_dir(home.join("other")).unwrap();
        std::os::unix::fs::symlink(home.join("shop/b.txt"), home.join("other/b.txt")).unwrap();
        let editor = |pane: &str| {
            let state = editors.home.client().state();
            let panes = super::panes(&state.projects[0].tabs[0].layout, None);
            let found = panes
                .into_iter()
                .find(|found| found.id.0.to_string() == pane);
            match &found.unwrap().content {
                Content::Editor(editor) => editor.clone(),
                other => panic!("{other:?}"),
            }
        };
        let path = |name: &str| home.join(name).into_os_string().into_string().unwrap();
        let open = |name: &str| {
            let out = editors.home.kea(&["edit", &editors.first, &path(name)]);
            // A question about a swap file would be here.
            assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{name}");
            let said = String::from_utf8(out.stdout).unwrap();
            let pane = said.trim().strip_prefix("pane: ").unwrap().to_owned();
            assert_eq!(editor(&pane).file, Text::Utf8(path(name)));
            pane
        };

        let by_link = open("link/a.txt");
        let by_name = open("shop/a.txt");
        let first = editor(&by_link);
        assert_eq!(first.root, Some(Text::Utf8(path("shop"))));
        // One text: what somebody types by one name is there by the other.
        editors.press(&by_link, &["i", "n", "e", "w", "escape"]);
        let captured = editors.capture(&by_name);
        assert!(rows(&captured)[0].ends_with("newline 1"), "{captured:#}");
        // With text that is not saved too.
        let again = open("link/a.txt");
        // The first two do not exist yet, and of the third only the file is a link.
        let others = ["link/new.txt", "shop/new.txt", "other/b.txt"].map(open);
        for pane in [by_name, again].iter().chain(&others) {
            assert_eq!(editor(pane).program, first.program);
        }
        assert_eq!(editor(&by_link).file, Text::Utf8(path("link/a.txt")));
    }
}

#[test]
fn a_pane_has_the_name_of_what_a_plugin_shows() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        // As oil.nvim does when one goes back to a folder: the buffer is there already, and the plugin saves it.
        // Its list of a folder is this folder.
        let show = "(function() local b = vim.api.nvim_create_buf(false, false) \
                    vim.api.nvim_buf_set_name(b, 'oil:///made/shop/') vim.bo[b].buftype = 'acwrite' \
                    vim.api.nvim_win_set_buf(0, b) return b end)()";
        editors.lua(&pane, show);
        eventually("the pane has its name", || {
            let state = editors.home.client().state();
            super::panes(&state.projects[0].tabs[0].layout, None)
                .iter()
                .any(|pane| match &pane.content {
                    Content::Editor(editor) => editor.file == Text::Utf8("/made/shop/".into()),
                    _ => false,
                })
        });
    }
}

#[test]
fn a_folder_opens_when_a_plugin_gives_it_another_name() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        // As oil.nvim does with a folder that nobody opened before.
        let take = "vim.api.nvim_create_autocmd('BufAdd', { nested = true, callback = function(event) \
                    if vim.fn.isdirectory(event.match) == 1 then \
                    vim.api.nvim_buf_set_name(event.buf, 'oil://' .. event.match .. '/') end end })";
        editors.lua(&pane, take);
        fs::create_dir(editors.home.path.join("shop/src")).unwrap();
        editors.edit("shop/src", &[]);
    }
}

#[test]
fn a_file_name_with_a_line_break_runs_nothing() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        editors.lua(&pane, "vim.cmd('command! Ran let g:ran = 1')");
        // `:edit` is no command of Kea's, so Neovim gets it as a text.
        let open = "vim.cmd.Kea('edit ' .. vim.fn.fnameescape('x' .. string.char(10) .. 'Ran'))";
        assert_eq!(editors.lua(&pane, &format!("{open} and vim.g.ran")), "nil");
    }
}

/// Counts what Neovim tells the server of its panes: that text is unsaved or saved, what it tells while the cursor
/// moves, and all. It also tells where the cursor rests, and on a slow machine that is between two keys too.
const COUNTS: &str = "lua << E
local notify = vim.rpcnotify
Flips, Moves, All = 0, 0, 0
local was, moved = '', 0
vim.api.nvim_create_autocmd({ 'CursorMoved', 'CursorMovedI' }, {
  callback = function() moved = vim.uv.hrtime() end,
})
vim.rpcnotify = function(channel, name, panes, ...)
  if name == 'kea_panes' then
    local unsaved = vim.iter(panes):map(function(pane) return tostring(pane[6]) end):join(' ')
    if unsaved ~= was then
      Flips = Flips + 1
    elseif vim.uv.hrtime() - moved < 200e6 then
      Moves = Moves + 1
    end
    was, All = unsaved, All + 1
  end
  return notify(channel, name, panes, ...)
end
E
set autoread
";

#[test]
fn the_state_says_when_a_pane_has_unsaved_text() {
    std::thread::scope(|all| {
        for folder in neovims() {
            all.spawn(move || {
                let mut editors = Editors::new(&folder);
                let init = setup_folder(&editors.home).join("init.vim");
                fs::write(init, format!("{SETUP}{COUNTS}")).unwrap();
                let pane = editors.edit("shop/a.txt", &[]);
                let same = editors.edit("shop/a.txt", &[]);
                let other = editors.edit("shop/b.txt", &[]);
                let unsaved = |editors: &Editors, pane: &str| {
                    let id = PaneId(pane.parse().unwrap());
                    let project = &editors.home.client().state().projects[0];
                    let panes = super::panes(&project.tabs[0].layout, None);
                    let found = panes.into_iter().find(|pane| pane.id == id).unwrap();
                    match &found.content {
                        Content::Editor(editor) => editor.unsaved,
                        other => panic!("{other:?}"),
                    }
                };
                let flips = |editors: &Editors, what: &str, to: bool| {
                    eventually(what, || unsaved(editors, &pane) == to);
                    assert_eq!(unsaved(editors, &same), to, "{what}: the other pane");
                    let captured = editors.capture(&pane);
                    assert_eq!(captured["unsaved"] == true, to, "{what}: {captured}");
                };
                let told = |editors: &Editors| {
                    let file = editors.home.path.join("told");
                    let _ = fs::remove_file(&file);
                    editors.type_text(
                        &pane,
                        ":call writefile([luaeval('Flips .. [[ ]] .. Moves .. [[ ]] .. All'), ''], $HOME .. '/told')",
                    );
                    editors.press(&pane, &["enter"]);
                    eventually("the count", || {
                        fs::read_to_string(&file).is_ok_and(|text| text.ends_with("\n\n"))
                    });
                    let counts = fs::read_to_string(file).unwrap();
                    let counts = counts.trim().split(' ');
                    let counts: Vec<u64> = counts.map(|count| count.parse().unwrap()).collect();
                    <[u64; 3]>::try_from(counts).unwrap()
                };
                let command = |editors: &Editors, pane: &str, command: &str| {
                    editors.type_text(pane, &format!(":{command}"));
                    editors.press(pane, &["enter"]);
                };

                editors.press(&pane, &["j"]);
                flips(&editors, "nothing typed", false);
                let count = |editors: &Editors| {
                    let told = told(editors);
                    (told, editors.home.client().state().position.revision)
                };
                // The last editor can still tell that it opened.
                let mut before = count(&editors);
                eventually("a rest", || {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    let last = std::mem::replace(&mut before, count(&editors));
                    last == before
                });
                editors.press(&pane, &["i"]);
                for key in ["a", "b", "c", "d", "e", "f"] {
                    editors.press(&pane, &[key]);
                }
                flips(&editors, "typed", true);
                editors.press(&pane, &["escape", "x", "x"]);
                assert!(!unsaved(&editors, &other));
                let after = count(&editors);
                let more = |at: usize| after.0[at] - before.0[at];
                assert_eq!(more(0), 1, "it is said once");
                // A rest can be told just as the next key comes, but not one for each of the 9 keys.
                assert!(more(1) < 4, "{before:?}, {after:?}");
                let changes = after.1 - before.1;
                assert!((1..=more(2)).contains(&changes), "{before:?}, {after:?}");
                let shown = editors.home.kea(&["project", "show", "shop"]);
                let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
                assert_eq!(shown.matches("running, not saved").count(), 2, "{shown}");

                command(&editors, &pane, "w");
                flips(&editors, "written", false);
                editors.press(&pane, &["d", "d"]);
                flips(&editors, "a line is gone", true);
                editors.press(&pane, &["u"]);
                flips(&editors, "undone", false);

                // From another pane, which is not the one with the keys.
                command(&editors, &other, "call setbufline('a.txt', 1, 'new')");
                flips(&editors, "changed from elsewhere", true);
                command(&editors, &other, "wall");
                flips(&editors, "all written", false);

                // The pane shows another file, and comes back.
                editors.press(&pane, &["x"]);
                flips(&editors, "changed", true);
                command(&editors, &pane, "set hidden");
                command(&editors, &pane, "edit c.txt");
                eventually("another file", || !unsaved(&editors, &pane));
                assert!(unsaved(&editors, &same));
                command(&editors, &pane, "buffer a.txt");
                flips(&editors, "the first file again", true);

                editors.kill_server();
                editors.serve(env!("CARGO_BIN_EXE_kea"));
                editors.capture(&pane);
                flips(&editors, "another server", true);
                // It changes while no server is there.
                command(&editors, &pane, "sleep 2 | write");
                editors.kill_server();
                std::thread::sleep(std::time::Duration::from_millis(2500));
                editors.serve(env!("CARGO_BIN_EXE_kea"));
                editors.capture(&pane);
                flips(&editors, "written without a server", false);

                // Somebody else changes the file, and Neovim reads it again.
                let file = editors.home.path.join("shop/a.txt");
                editors.press(&pane, &["x"]);
                flips(&editors, "changed again", true);
                fs::write(&file, "from outside, and longer\n").unwrap();
                command(&editors, &pane, "edit!");
                flips(&editors, "read again", false);
            });
        }
    });
}

#[test]
fn the_setup_is_apart_and_kea_writes_the_first_file_only_once() {
    for folder in neovims() {
        let editors = Editors::with_setup(&folder, None);
        // The setup of the terminal's Neovim, which has no say here.
        let terminal = editors.home.path.join("config/nvim");
        fs::create_dir_all(&terminal).unwrap();
        fs::write(terminal.join("init.lua"), "vim.g.terminal = 1\n").unwrap();
        let pane = editors.edit("shop/a.txt", &[]);
        for (what, around) in [
            ("config", "config"),
            ("data", "data"),
            ("state", "state"),
            ("cache", "cache"),
        ] {
            let own = format!("{around}/kea-{}/nvim", editors.home.profile());
            assert_eq!(
                editors.lua(&pane, &format!("vim.fn.stdpath('{what}')")),
                editors.home.path.join(own).display().to_string()
            );
        }
        assert_eq!(editors.lua(&pane, "vim.g.terminal"), "nil");
        assert_eq!(editors.lua(&pane, "vim.o.number"), "true");

        let init = setup_folder(&editors.home).join("init.lua");
        let first = fs::read_to_string(&init).unwrap();
        assert!(first.lines().all(|line| line.starts_with("--")), "{first}");
        // The next Neovim leaves what the person made of it, and it wins over Kea's defaults.
        let mine = "vim.g.before = vim.o.scrolloff\nvim.o.number = false\n";
        fs::write(&init, mine).unwrap();
        editors.home.call(&["pane", "close", &pane]);
        let pane = editors.edit("shop/a.txt", &[]);
        assert_eq!(fs::read_to_string(&init).unwrap(), mine);
        assert_eq!(editors.lua(&pane, "vim.o.number"), "false");
        assert_eq!(editors.lua(&pane, "vim.g.before"), "8");
        assert_eq!(rows(&editors.capture(&pane))[0].trim(), "line 1");
    }
}

/// The part of the docs that says how a mapping calls Kea.
fn calls_kea() -> &'static str {
    let docs = include_str!("../../../../docs/editor-setup.md");
    let from = docs.find("-- Runs a command of Kea").unwrap();
    let part = &docs[from..];
    &part[..part.find("```").unwrap()]
}

#[test]
fn a_mapping_of_the_person_calls_kea_and_outside_kea_it_only_says_so() {
    for folder in neovims() {
        let more = "vim.keymap.set('n', '<F7>', function() kea('pane', 'rename', 'from vim') end)
            vim.keymap.set('n', '<F8>', function() kea('pane', 'nonsense') end)";
        let init = format!("{}{more}", calls_kea());
        let editors = Editors::with_setup(&folder, Some(&init));
        let first = editors.edit("shop/a.txt", &[]);
        // The second one is in the same Neovim.
        let pane = editors.edit("shop/b.txt", &[]);
        editors.press(&pane, &["f7"]);
        let has = |pane: &str| {
            editors
                .home
                .call(&["project", "list"])
                .to_string()
                .contains(pane)
        };
        eventually("the pane has the name", || has("from vim"));
        let shown = editors.home.call(&["editor", "show", "from vim"]);
        assert_eq!(
            shown["editor"]["pane"].to_string(),
            pane,
            "not {first}: {shown}"
        );
        editors.press(&pane, &["f8"]);
        eventually("the error is a note", || {
            let said = editors.home.call(&["editor", "messages", &pane]);
            said.to_string().contains("'pane' needs one of")
        });

        // As in a terminal without Kea.
        let file = editors.home.path.join("outside.lua");
        fs::write(&file, format!("{init}\nvim.g.after = 1\n")).unwrap();
        let mut nvim = std::process::Command::new(folder.join("nvim"));
        nvim.args(["--headless", "--clean", "-n", "-u"]).arg(&file);
        nvim.args([
            "-c",
            "exe \"normal \\<F6>\"",
            "-c",
            "echo g:after",
            "-c",
            "qa!",
        ]);
        let out = nvim
            .env_remove("KEA_BIN")
            .env_remove("KEA_PANE")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(said.contains("This Neovim does not run in Kea."), "{said}");
        assert!(out.status.success() && !said.contains("Error"), "{said}");
    }
}

/// Each mapping that Kea's setup makes, with its mode.
const MAPPINGS: [(&str, &str); 14] = [
    ("n", "ZZ"),
    ("n", "ZQ"),
    ("n", "<C-w>h"),
    ("n", "<C-w><C-v>"),
    ("x", "<C-w>c"),
    ("n", "gt"),
    ("n", "q:"),
    ("n", "q/"),
    ("n", "q?"),
    ("c", "<Up>"),
    ("c", "<Down>"),
    ("c", "<Left>"),
    ("c", "<Right>"),
    ("c", "<C-f>"),
];

#[test]
fn the_person_can_change_and_remove_each_mapping_of_kea() {
    let every = |what: &str| {
        let lines = MAPPINGS.map(|(mode, keys)| what.replace("MODE", mode).replace("KEYS", keys));
        lines.join("\n")
    };
    for folder in neovims() {
        for (init, now) in [
            (String::new(), "kea_editor"),
            (
                every("vim.keymap.set('MODE', 'KEYS', '<Cmd>let g:mine = 1<CR>')"),
                "g:mine",
            ),
            (every("vim.keymap.del('MODE', 'KEYS')"), ""),
        ] {
            // The arrows call a function, which has no text.
            let all = "vim.g.all = function()
                local all = {}
                for _, map in ipairs({ MAPS }) do
                  local has = vim.fn.maparg(map[2], map[1], false, true)
                  table.insert(all, has.callback and 'kea_editor' or has.rhs or '')
                end
                return table.concat(all, ' ')
              end";
            let maps = MAPPINGS.map(|(mode, keys)| format!("{{ '{mode}', '{keys}' }}"));
            let init = format!("{init}\n{}", all.replace("MAPS", &maps.join(", ")));
            let init = init.replace("vim.g.all =", "vim.o.timeoutlen = 50\n_G.all =");
            let editors = Editors::with_setup(&folder, Some(&init));
            let pane = editors.edit("shop/a.txt", &[]);
            let is_right = |said: String| {
                let count = if now.is_empty() { 0 } else { MAPPINGS.len() };
                let own = said.matches("kea_editor").count();
                said.matches(now).count() == count || now.is_empty() && own == 0
            };
            let said = editors.lua(&pane, "_G.all()");
            assert!(is_right(said.clone()), "{now}: {said}");
            // Kea takes some away while a recording runs, and brings back only its own.
            editors.press(&pane, &["q", "a"]);
            editors.press(&pane, &["q"]);
            // With a mapping of the person that begins with it, `q` waits for the next key.
            std::thread::sleep(Duration::from_millis(300));
            let said = editors.lua(&pane, "_G.all()");
            assert!(is_right(said.clone()), "after a recording, {now}: {said}");
        }
        // The keys of a list of messages.
        let init = "vim.api.nvim_create_autocmd('FileType', { pattern = 'kea-list', callback = function(event)
              vim.keymap.set('n', 'q', '<Cmd>let g:mine = 1<CR>', { buffer = event.buf })
              vim.keymap.del('n', '<Esc>', { buffer = event.buf })
            end })";
        let editors = Editors::with_setup(&folder, Some(init));
        let pane = editors.edit("shop/a.txt", &[]);
        editors.type_text(&pane, ":lua kea_editor.page({{'hello', 0}})");
        editors.press(&pane, &["enter"]);
        eventually("the list is open", || {
            editors.lua(&pane, "vim.bo.filetype") == "kea-list"
        });
        let rhs = |keys: &str| editors.lua(&pane, &format!("vim.fn.maparg('{keys}', 'n')"));
        assert_eq!(rhs("q"), "<Cmd>let g:mine = 1<CR>");
        assert_eq!(rhs("<Esc>"), "");
    }
}

#[test]
fn an_error_in_the_setup_is_shown_and_the_editor_goes_on() {
    for folder in neovims() {
        let editors = Editors::with_setup(&folder, Some("vim.o.number = false\nnone.x = 1\n"));
        let pane = editors.edit("shop/b.txt", &[]);
        // Without a number: what came before the error counts.
        assert_eq!(rows(&editors.capture(&pane))[0].trim(), "other");
        let said = editors
            .home
            .call(&["editor", "messages", &pane])
            .to_string();
        assert!(
            said.contains("init.lua:2:") && said.contains("global 'none'"),
            "{said}"
        );
    }
}

#[test]
fn a_language_server_runs_when_its_program_is_there() {
    for folder in neovims() {
        let editors = Editors::with_setup(&folder, None);
        let home = &editors.home.path;
        let program = home.join("bin/rust-analyzer");
        fs::create_dir(home.join("bin")).unwrap();
        // It says that it runs, and then never answers.
        let script = format!(
            "#!/bin/sh\necho runs >> '{}/runs'\ncat > /dev/null\n",
            home.display()
        );
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir_all(home.join("shop/crate/src")).unwrap();
        for file in ["Cargo.lock", "crate/Cargo.toml", "crate/src/main.rs"] {
            fs::write(home.join("shop").join(file), "").unwrap();
        }
        fs::write(home.join("shop/App.svelte"), "<p>hello</p>\n").unwrap();

        let clients = "#vim.lsp.get_clients({bufnr = 0, _uninitialized = true})";
        // Outside of the project nobody trusts the code, also beside a file that marks a folder.
        fs::create_dir(home.join("out")).unwrap();
        for file in ["Cargo.lock", "x.rs"] {
            fs::write(home.join("out").join(file), "").unwrap();
        }
        let outside = editors.edit("out/x.rs", &[]);
        assert_eq!(editors.lua(&outside, "vim.bo.filetype"), "rust");
        assert_eq!(editors.lua(&outside, clients), "0");

        let rust = editors.edit("shop/crate/src/main.rs", &[]);
        eventually("the server runs", || home.join("runs").exists());
        // In the folder of the workspace, not of the crate.
        let shop = fs::canonicalize(home.join("shop")).unwrap();
        let root = "vim.lsp.get_clients({bufnr = 0, _uninitialized = true})[1].root_dir";
        assert_eq!(editors.lua(&rust, root), shop.display().to_string());
        assert_eq!(fs::read_to_string(home.join("runs")).unwrap(), "runs\n");

        let svelte = editors.edit("shop/App.svelte", &[]);
        assert_eq!(editors.lua(&svelte, "vim.bo.filetype"), "svelte");
        assert_eq!(editors.lua(&svelte, "vim.lsp.is_enabled('svelte')"), "true");
        assert_eq!(editors.lua(&svelte, clients), "0");
        assert_eq!(rows(&editors.capture(&svelte))[0].trim(), "1 <p>hello</p>");

        // The line in the first file turns off every one that Kea turns on.
        let init = setup_folder(&editors.home).join("init.lua");
        let first = fs::read_to_string(&init).unwrap();
        let off = first.lines().find(|line| line.ends_with("}, false)"));
        fs::write(&init, off.unwrap().trim_start_matches("-- ")).unwrap();
        for pane in [rust, svelte] {
            editors.home.call(&["pane", "close", &pane]);
        }
        let rust = editors.edit("shop/crate/src/main.rs", &[]);
        let on = "#vim.lsp.get_configs({enabled = true})";
        assert_eq!(editors.lua(&rust, on), "0");
    }
}

#[test]
fn a_file_type_and_a_project_choose_their_own_indent() {
    for folder in neovims() {
        let editors = Editors::with_setup(&folder, None);
        let home = &editors.home.path;
        let tabs = "root = true\n[*]\nindent_style = tab\n";
        let four = "root = true\n[*]\nindent_style = space\nindent_size = 4\n";
        for (at, rule) in [("none", "root = true\n"), ("tabs", tabs), ("four", four)] {
            fs::create_dir(home.join("shop").join(at)).unwrap();
            fs::write(home.join("shop").join(at).join(".editorconfig"), rule).unwrap();
        }
        // What one more step gives, as Neovim itself counts it.
        for (file, indent) in [
            ("none/a.ts", "2 spaces"),
            ("none/a.php", "2 spaces"),
            ("none/a.rs", "4 spaces"),
            ("none/a.go", "tab"),
            ("none/Makefile", "tab"),
            ("tabs/a.ts", "tab"),
            ("tabs/a.php", "tab"),
            ("tabs/a.rs", "tab"),
            ("four/a.ts", "4 spaces"),
            ("four/a.php", "4 spaces"),
            ("four/a.rs", "4 spaces"),
            ("four/a.go", "4 spaces"),
        ] {
            let pane = editors.edit(&format!("shop/{file}"), &[]);
            let found = "vim.bo.expandtab and vim.fn.shiftwidth() .. ' spaces' or 'tab'";
            assert_eq!(editors.lua(&pane, found), indent, "{file}");
            editors.home.call(&["pane", "close", &pane]);
        }
    }
}

#[test]
fn a_folder_that_kea_cannot_make_stops_no_file() {
    for folder in neovims() {
        for case in ["config", "state", "link"] {
            let editors = Editors::with_setup(&folder, None);
            let home = &editors.home.path;
            let own = setup_folder(&editors.home);
            fs::remove_dir(&own).unwrap();
            fs::remove_dir(own.parent().unwrap()).unwrap();
            let closed = home.join(if case == "state" { "state" } else { "config" });
            fs::create_dir_all(&closed).unwrap();
            let mode = |mode| fs::set_permissions(&closed, fs::Permissions::from_mode(mode));
            match case {
                "link" => {
                    std::os::unix::fs::symlink(home.join("gone"), own.parent().unwrap()).unwrap();
                }
                _ => mode(0o555).unwrap(),
            }
            let out = editors.home.kea(&["edit", &editors.first, "shop/b.txt"]);
            mode(0o755).unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{case}: {said}");
        }
    }
}

#[test]
fn a_swap_file_of_its_own_is_not_the_one_of_another_neovim() {
    for folder in neovims() {
        let editors = Editors::with_setup(&folder, None);
        let state = editors.home.path.join("state");
        fs::create_dir_all(state.join("nvim/swap")).unwrap();
        // Neovim cannot write into the first folder, so it takes the second.
        let own = state.join(format!("kea-{}/nvim/swap", editors.home.profile()));
        fs::create_dir_all(&own).unwrap();
        fs::set_permissions(&own, fs::Permissions::from_mode(0o555)).unwrap();
        let out = editors.home.kea(&["edit", &editors.first, "shop/b.txt"]);
        assert_eq!(String::from_utf8_lossy(&out.stderr), "");
        assert_eq!(fs::read_dir(state.join("nvim/swap")).unwrap().count(), 1);
    }
}

#[test]
fn a_key_after_a_restart_goes_to_its_own_pane() {
    for folder in neovims() {
        let mut editors = Editors::new(&folder);
        let a = editors.edit("shop/a.txt", &[]);
        let b = editors.edit("shop/b.txt", &[]);
        // Neovim waits in A: for Enter after a long message, and for any key.
        for (asks, left) in [
            (":echo \"1\\n2\\n3\"", " ther"),
            (":call getchar()", " her"),
        ] {
            editors.type_text(&a, asks);
            editors.press(&a, &["enter"]);
            // Neovim 0.14 also answers in a `getchar()`, so this need not say that it waits.
            editors.capture_waiting(&a);
            editors.kill_server();
            editors.serve(env!("CARGO_BIN_EXE_kea"));
            editors.press(&b, &["x"]);
            assert!(rows(&editors.capture(&b))[0].ends_with(left), "{asks}");
            assert_eq!(editors.lua(&a, "vim.bo.modified"), "false", "{asks}");
        }
    }
}

#[test]
fn unsaved_text_of_a_neovim_with_the_folders_from_before_is_found() {
    for folder in neovims() {
        let editors = Editors::with_setup(&folder, None);
        let home = &editors.home.path;
        // As one that an older Kea started, or the one of the terminal, and it was killed.
        let dies = "lua vim.api.nvim_buf_set_lines(0, 0, 1, false, {'never saved'}) \
                    vim.cmd.preserve() vim.uv.kill(vim.uv.os_getpid(), 9)";
        let mut old = editors.home.command(folder.join("nvim"));
        old.args(["--headless", "shop/b.txt", "-c", dies]);
        for name in ["config", "data", "state", "cache"] {
            old.env(format!("XDG_{}_HOME", name.to_uppercase()), home.join(name));
        }
        old.env_remove("NVIM_APPNAME");
        assert!(!old.output().unwrap().status.success());
        let swaps = home.join("state/nvim/swap");
        let before = || fs::read_dir(&swaps).unwrap().count();
        assert_eq!(before(), 1);

        // A swap file has the name of the real file. The `.swo` is of a second Neovim.
        std::os::unix::fs::symlink("b.txt", home.join("shop/link.txt")).unwrap();
        let swp = fs::read_dir(&swaps)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let swo = swp.with_extension("swo");
        for (file, from, to) in [("shop/link.txt", &swp, &swp), ("shop/b.txt", &swp, &swo)] {
            fs::rename(from, to).unwrap();
            let out = editors.home.kea(&["edit", &editors.first, file]);
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(said.contains(to.to_str().unwrap()), "{file}: {said}");
            let pane = String::from_utf8(out.stdout).unwrap();
            let pane = pane.trim().strip_prefix("pane: ").unwrap();
            editors.home.call(&["pane", "close", pane]);
        }
        fs::rename(&swo, &swp).unwrap();
        let out = editors.home.kea(&["edit", &editors.first, "shop/b.txt"]);
        assert_eq!(before(), 1, "the new one is in Kea's own folder");
        let pane = String::from_utf8(out.stdout).unwrap();
        let pane = pane.trim().strip_prefix("pane: ").unwrap();
        editors.type_text(pane, ":recover");
        editors.press(pane, &["enter"]);
        eventually("the text is there again", || {
            editors.press(pane, &["enter"]);
            rows(&editors.capture(pane))[0].ends_with("never saved")
        });
    }
}

/// Both know the Kea of their server and have the variables of the person. Only Kea's Neovim has Kea's setup.
#[test]
fn an_editor_and_a_terminal_differ_only_in_the_setup_of_neovim() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let home = &editors.home;
        let settings = home.call(&["server", "show"])["settings"].clone();
        let settings = Path::new(settings.as_str().unwrap());
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        fs::write(settings, "[env]\nMINE = 'yes'\n").unwrap();
        let kea = home.folder().join("bin/kea").display().to_string();

        let out = home.path.join("terminal.txt");
        let print = format!(
            r#"echo "$MINE $KEA_BIN $KEA_GUIDE ${{PATH%%:*}} ${{NVIM_APPNAME-none}}" > '{0}_'; mv '{0}_' '{0}'"#,
            out.display()
        );
        home.call(&["tab", "new", "shop", "--", "sh", "-c", &print]);
        eventually("the terminal said it", || out.exists());
        let bin = home.folder().join("bin").display().to_string();
        let both = format!("yes {kea} {kea} guide {bin}");
        let said = fs::read_to_string(out).unwrap();
        assert_eq!(said, format!("{both} none\n"));

        // The first Neovim starts now, with the variables from before the file was wrong, and it says so.
        fs::write(settings, "[env]\nMINE = 7\n").unwrap();
        let out = home.kea(&["edit", &editors.first, "shop/a.txt"]);
        let warned = String::from_utf8(out.stderr).unwrap();
        assert!(warned.contains("settings.toml: line 2"), "{warned}");
        let pane = String::from_utf8(out.stdout).unwrap();
        let pane = pane.trim().strip_prefix("pane: ").unwrap();
        let env = "table.concat({vim.env.MINE, vim.env.KEA_BIN, vim.env.KEA_GUIDE, \
                   vim.split(vim.env.PATH, ':')[1], vim.env.NVIM_APPNAME}, ' ')";
        let name = format!("kea-{}/nvim", home.profile());
        assert_eq!(editors.lua(pane, env), format!("{both} {name}"));
    }
}
