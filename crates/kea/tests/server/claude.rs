//! The live link for Claude Code. A small client plays Claude Code, as version 2.1.356 was seen to do it.

use std::collections::VecDeque;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{WebSocketStream, client_async};

use crate::client::{Home, LIMIT, Server, Way, eventually};
use crate::editor::{Editors, neovims, setup_folder};
use crate::screens::shows;
use crate::streams::block_on;
use crate::turns::on_each;
use crate::workers::tab;

/// What a program in a pane and the lock file say.
struct Found {
    port: u16,
    token: String,
}

fn locks(home: &Home) -> Vec<PathBuf> {
    let found = fs::read_dir(home.path.join(".claude/ide"));
    found
        .into_iter()
        .flatten()
        .map(|file| file.unwrap().path())
        .collect()
}

/// The link as Claude Code finds it.
fn way(home: &Home) -> Found {
    // The server answers when it has the link.
    home.run(&["project", "list"]);
    let [lock] = &locks(home)[..] else {
        panic!("{:?}", locks(home));
    };
    let port = lock.file_stem().unwrap().to_str().unwrap().parse().unwrap();
    let said: Value = serde_json::from_slice(&fs::read(lock).unwrap()).unwrap();
    let token = said["authToken"].as_str().unwrap().to_owned();
    Found { port, token }
}

/// A server for a person who uses Claude Code, with a project and no Neovim.
fn home() -> (Home, Server) {
    let home = Home::with_workers(Way::Session);
    fs::create_dir(home.path.join(".claude")).unwrap();
    let server = home.serve();
    home.run(&["project", "new", "--local", "shop", "--folder", "."]);
    (home, server)
}

struct Claude {
    socket: WebSocketStream<tokio::net::TcpStream>,
    last: u64,
    /// Notices that came before an answer.
    notices: VecDeque<Value>,
}

impl Claude {
    async fn enters(way: &Found) -> Option<Claude> {
        let url = format!("ws://127.0.0.1:{}/", way.port);
        let mut request = url.into_client_request().unwrap();
        let headers = request.headers_mut();
        headers.insert(
            "x-claude-code-ide-authorization",
            way.token.parse().unwrap(),
        );
        headers.insert("sec-websocket-protocol", "mcp".parse().unwrap());
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", way.port))
            .await
            .ok()?;
        let (socket, _) = client_async(request, stream).await.ok()?;
        Some(Claude {
            socket,
            last: 0,
            notices: VecDeque::new(),
        })
    }

    /// As one that runs in this process.
    async fn starts(way: &Found, process: u64) -> Claude {
        let mut claude = Claude::enters(way).await.expect("it comes in");
        let hello = claude
            .asks("initialize", json!({"protocolVersion": "2025-11-25"}))
            .await;
        assert_eq!(hello["result"]["serverInfo"]["name"], "Kea");
        claude.says("notifications/initialized", json!({})).await;
        claude.says("ide_connected", json!({"pid": process})).await;
        let tools = claude.asks("tools/list", json!({})).await;
        assert_eq!(tools["result"]["tools"][0]["name"], "getDiagnostics");
        // Claude Code does not listen before this answer.
        claude.notices.clear();
        claude
    }

    async fn send(&mut self, text: String) {
        self.socket.send(Message::text(text)).await.unwrap();
    }

    async fn says(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string())
            .await;
    }

    async fn notice(&mut self) -> Option<Value> {
        match self.notices.pop_front() {
            Some(notice) => Some(notice),
            None => self.next().await,
        }
    }

    /// `None`: Kea closed the connection.
    async fn next(&mut self) -> Option<Value> {
        loop {
            match timeout(LIMIT, self.socket.next()).await.expect("in time")? {
                Ok(Message::Text(text)) => return Some(serde_json::from_str(&text).unwrap()),
                Ok(Message::Ping(_)) => {}
                Ok(_) | Err(_) => return None,
            }
        }
    }

    /// The answer.
    async fn asks(&mut self, method: &str, params: Value) -> Value {
        self.last += 1;
        let ask = json!({"jsonrpc": "2.0", "id": self.last, "method": method, "params": params});
        self.send(ask.to_string()).await;
        loop {
            let said = self.next().await.expect("an answer");
            match said["id"] == self.last {
                true => return said,
                false => self.notices.push_back(said),
            }
        }
    }

    /// `by`: what the model adds.
    async fn checks(&mut self, args: Value, by: Value) -> Value {
        let params = json!({"name": "getDiagnostics", "arguments": args, "_meta": by});
        self.asks("tools/call", params).await["result"].clone()
    }

    /// Waits until this is what the person sees, and gives how many notices came until then.
    async fn sees(&mut self, file: &Path, lines: Option<(u64, u64)>, text: &str) -> usize {
        let mut last = Value::Null;
        for count in 1.. {
            let said = timeout(Duration::from_secs(15), self.notice()).await;
            let Ok(Some(said)) = said else {
                panic!("not {file:?} {lines:?}, and last: {last:#}");
            };
            let is = &said["params"];
            let at = &is["selection"];
            let seen = (at["isEmpty"] == false).then(|| {
                (
                    at["start"]["line"].as_u64().unwrap(),
                    at["end"]["line"].as_u64().unwrap(),
                )
            });
            if is["filePath"] == json!(file) && seen == lines && is["text"] == text {
                assert_eq!(said["method"], "selection_changed");
                return count;
            }
            last = said;
        }
        unreachable!()
    }

    async fn hears_nothing(&mut self) {
        let news = timeout(Duration::from_millis(700), self.notice()).await;
        assert!(news.is_err(), "{news:?}");
    }
}

pub fn process(home: &Home, pane: u64) -> u64 {
    let state = home.client().state();
    let state = serde_json::to_value(state).unwrap();
    fn find(value: &Value, pane: u64) -> Option<u64> {
        if value["id"] == pane && value["folder"].is_string() {
            return value
                .pointer("/content/terminal/state/running/pid")?
                .as_u64();
        }
        match value {
            Value::Object(all) => all.values().find_map(|v| find(v, pane)),
            Value::Array(all) => all.iter().find_map(|v| find(v, pane)),
            _ => None,
        }
    }
    find(&state["projects"], pane).unwrap_or_else(|| panic!("{state:#}"))
}

/// The first line of the answer to such a request, and all that comes after it.
fn knock(port: u16, headers: &str) -> (String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    let ask = format!("GET / HTTP/1.1\r\n{headers}\r\n");
    stream.write_all(ask.as_bytes()).unwrap();
    let mut said = Vec::new();
    let mut piece = [0; 1024];
    while !said.windows(4).any(|end| end == b"\r\n\r\n") {
        match stream.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => said.extend(&piece[..n]),
            Err(e) if e.kind() == ErrorKind::ConnectionReset => break,
            Err(e) => panic!("{e}"),
        }
    }
    // The first ping can come with the greeting, and is no text.
    let said = String::from_utf8_lossy(&said);
    let (first, rest) = said.split_once("\r\n").unwrap_or_default();
    (first.to_owned(), rest.to_owned())
}

#[test]
fn only_a_program_with_the_token_comes_in() {
    let (home, _server) = home();
    let Found { port, token } = way(&home);
    let lock = locks(&home).remove(0);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&lock), mode(lock.parent().unwrap())), (0o600, 0o700));
    assert!(token.len() == 64, "{token}");

    let upgrade = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
                   Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
    let here = format!("Host: 127.0.0.1:{port}\r\n");
    let right = format!("X-Claude-Code-Ide-Authorization: {token}\r\n");
    let wrong = format!("X-Claude-Code-Ide-Authorization: {}\r\n", "0".repeat(64));
    let (first, _) = knock(port, &[&here, upgrade, &right].concat());
    assert_eq!(first, "HTTP/1.1 101 Switching Protocols");
    let mut refusals = Vec::new();
    for headers in [
        [&here, upgrade].concat(),
        [&here, upgrade, &wrong].concat(),
        [&here, upgrade, &right[..right.len() - 3], "\r\n"].concat(),
        [&here, upgrade, &right, &wrong].concat(),
        // A web page, by the address and by a name that leads here.
        [&here, upgrade, &right, "Origin: https://example.org\r\n"].concat(),
        [&here, upgrade, &right, "Origin: null\r\n"].concat(),
        [&format!("Host: example.org:{port}\r\n"), upgrade, &right].concat(),
        [upgrade, &right].concat(),
    ] {
        let (first, rest) = knock(port, &headers);
        assert_eq!(first, "HTTP/1.1 403 Forbidden", "{headers}");
        refusals.push(rest);
    }
    refusals.dedup();
    assert_eq!(
        refusals.len(),
        1,
        "a refusal does not say why: {refusals:?}"
    );
    // No WebSocket, as a page asks for a picture.
    let (first, rest) = knock(port, &[&*here, &*right].concat());
    assert!(
        !first.contains("101") && !rest.contains("Kea"),
        "{first} {rest}"
    );
    #[cfg(target_os = "linux")]
    assert!(TcpStream::connect(("127.0.0.2", port)).is_err());
}

#[test]
fn too_many_and_too_much_are_sent_away() {
    let (home, _server) = home();
    let way = way(&home);
    let pane = tab(&home, "sleep 1000");
    let process = process(&home, pane);
    // They say nothing. Some have a place at the door, and the others are closed at once.
    let silent: Vec<_> = (0..50)
        .map(|_| TcpStream::connect(("127.0.0.1", way.port)).unwrap())
        .collect();
    let is_closed = |mut stream: &TcpStream, wait: Duration| {
        stream.set_read_timeout(Some(wait)).unwrap();
        matches!(stream.read(&mut [0]), Ok(0))
            || matches!(stream.read(&mut [0]), Err(e) if e.kind() == ErrorKind::ConnectionReset)
    };
    std::thread::sleep(Duration::from_millis(300));
    let open = silent
        .iter()
        .filter(|stream| !is_closed(stream, Duration::from_millis(20)))
        .count();
    assert_eq!(open, 8);
    // Kea itself goes on, and the door is free again when their time is over.
    home.run(&["project", "list"]);
    eventually("they are gone", || {
        silent
            .iter()
            .all(|stream| is_closed(stream, Duration::from_millis(20)))
    });
    block_on(async {
        let mut inside = Vec::new();
        for _ in 0..32 {
            inside.push(Claude::starts(&way, process).await);
        }
        let mut more = Claude::enters(&way).await.unwrap();
        assert_eq!(more.next().await, None);
        let mut first = inside.remove(0);
        for (text, code) in [
            ("{", -32700),
            ("[]", -32600),
            (r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#, -32600),
        ] {
            first.send(text.to_owned()).await;
            let mut said = first.next().await.unwrap();
            while said["method"] == "selection_changed" {
                said = first.next().await.unwrap();
            }
            assert_eq!(said["error"]["code"], code, "{text}");
        }
        // Nothing here opens, writes, or runs something.
        for tool in ["openFile", "openDiff", "executeCode", "closeAllDiffTabs"] {
            let said = first
                .asks("tools/call", json!({"name": tool, "arguments": {}}))
                .await;
            assert_eq!(said["error"]["code"], -32602, "{tool}");
        }
        assert!(first.asks("ping", json!({})).await["result"].is_object());
        let _ = first
            .socket
            .send(Message::text("x".repeat((64 << 10) + 1)))
            .await;
        while first.next().await.is_some() {}
        // Its place is free.
        sleep(Duration::from_millis(100)).await;
        Claude::starts(&way, process).await;
    });
}

#[test]
fn a_claude_in_each_terminal_sees_what_the_person_selects() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let home = &editors.home;
        fs::create_dir(home.path.join(".claude")).unwrap();
        // The lock file comes with the next program.
        assert!(locks(home).is_empty());
        let terminals = [(); 2].map(|()| {
            tab(
                home,
                r#"echo "port $CLAUDE_CODE_SSE_PORT"; exec sleep 1000"#,
            )
        });
        let way = way(home);
        shows(home, terminals[0], &format!("port {}", way.port));
        let shop = home.path.join("shop");
        let (a, b) = (shop.join("a.txt"), shop.join("b.txt"));
        block_on(async {
            let mut claudes = Vec::new();
            for terminal in terminals {
                claudes.push(Claude::starts(&way, process(home, terminal)).await);
            }
            let (one, two) = (
                editors.edit("shop/a.txt", &[]),
                editors.edit("shop/b.txt", &[]),
            );
            // The one that opened last, before anybody goes to it. An agent that presses keys goes nowhere.
            editors.press(&one, &["0"]);
            for claude in &mut claudes {
                claude.sees(&b, None, "").await;
            }
            let connection = crate::streams::open(home).await;
            let room = || Some(crate::pictures::room((60, 20), (100, 30)));
            let mut first = crate::pictures::Window::attach(&connection, &one, room()).await;
            let mut second = crate::pictures::Window::attach(&connection, &two, room()).await;
            first.does(&["j", "V", "j"]).await;
            for claude in &mut claudes {
                claude.sees(&a, Some((1, 3)), "line 2\nline 3").await;
            }
            // Held keys: a few notices at most, as the core thins them.
            for _ in 0..40 {
                first.does(&["j"]).await;
                sleep(Duration::from_millis(15)).await;
            }
            let text: Vec<_> = (2..=43).map(|n| format!("line {n}")).collect();
            for claude in &mut claudes {
                let count = claude.sees(&a, Some((1, 43)), &text.join("\n")).await;
                assert!(count <= 4, "{count} notices");
            }
            second.does(&["v", "l", "l"]).await;
            for claude in &mut claudes {
                claude.sees(&b, Some((0, 0)), "oth").await;
            }
            second.does(&["escape"]).await;
            for claude in &mut claudes {
                claude.sees(&b, None, "").await;
            }
            // Claude Code does not use the place of the cursor.
            second.does(&["l"]).await;
            claudes[0].hears_nothing().await;

            // One that comes later hears it too.
            let mut late = Claude::starts(&way, process(home, terminals[0])).await;
            late.sees(&b, None, "").await;
            home.run(&["pane", "end", &two]);
            // Neovim ends the selection there when it closes the other window, and the core says the same.
            late.sees(&a, None, "").await;
            let shown = home.run(&["editor", "show"]);
            assert_eq!(shown["editor"]["file"], json!(a));
            assert_eq!(shown["editor"]["selection"], Value::Null);

            // The next Neovim tells what somebody selects there too.
            first.does(&["escape"]).await;
            home.run(&["editor", "restart"]);
            let mut first = crate::pictures::Window::attach(&connection, &one, room()).await;
            first.does(&["g", "g", "V"]).await;
            late.sees(&a, Some((0, 1)), "line 1").await;
        });
    });
}

/// The plugin of Kea shows the file above the input, and Claude Code shows it inside, as soon as nobody asks for it.
#[test]
fn the_file_has_one_label_and_claude_code_gets_its_own_back() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let home = &editors.home;
        fs::create_dir(home.path.join(".claude")).unwrap();
        let terminal = tab(home, "exec sleep 1000");
        let way = way(home);
        let file = home.path.join("shop/a.txt");
        let name = file.to_str().unwrap();
        let pane = terminal.to_string();
        let asks = |known: &str| {
            let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
            kea.args([
                "claude",
                "sees",
                &pane,
                &format!("--known={known}"),
                "--json",
            ]);
            kea.stdout(Stdio::piped()).spawn().unwrap()
        };
        let label = |asked: Child| -> Value {
            let out = asked.wait_with_output().unwrap();
            serde_json::from_slice::<Value>(&out.stdout).unwrap()["label"].clone()
        };
        block_on(async {
            let one = editors.edit("shop/a.txt", &[]);
            let connection = crate::streams::open(home).await;
            let room = || Some(crate::pictures::room((60, 20), (100, 30)));
            let mut window = crate::pictures::Window::attach(&connection, &one, room()).await;
            window.does(&["j"]).await;
            // Without a Claude Code that hears of the file, there is nothing to show.
            assert_eq!(home.run(&["claude", "sees", &pane])["label"], "");

            let mut claude = Claude::starts(&way, process(home, terminal)).await;
            claude.sees(&file, None, "").await;
            eventually("the line of the cursor", || {
                home.run(&["claude", "sees", &pane])["line"] == 2
            });
            assert_eq!(label(asks("")), name);
            claude.sees(Path::new(""), None, "").await;
            // Between two questions, and while one waits, it stays so.
            let mut waits = asks(name);
            claude.hears_nothing().await;
            window.does(&["V", "j"]).await;
            claude.sees(&file, Some((1, 3)), "line 2\nline 3").await;
            assert_eq!(label(waits), format!("{name}:2-3"));
            waits = asks(&format!("{name}:2-3"));
            window.does(&["escape"]).await;
            claude.sees(Path::new(""), None, "").await;
            assert_eq!(label(waits), name);

            waits = asks(name);
            claude.hears_nothing().await;
            waits.kill().unwrap();
            waits.wait().unwrap();
            claude.sees(&file, None, "").await;
        });
    });
}

#[test]
fn a_claude_that_starts_after_the_selection_hears_of_it() {
    let (home, _server) = home();
    let way = way(&home);
    block_on(async {
        let mut claude = Claude::enters(&way).await.unwrap();
        claude.says("ide_connected", json!({"pid": 1})).await;
        // The real one loses this, because it listens only after the answer to `tools/list`.
        let lost = claude.notice().await.unwrap();
        claude.asks("tools/list", json!({})).await;
        assert_eq!(claude.notice().await, Some(lost));
    });
}

#[test]
fn a_claude_of_another_project_hears_nothing_of_this_one() {
    let editors = Editors::new(&neovims()[0]);
    let home = &editors.home;
    fs::create_dir(home.path.join(".claude")).unwrap();
    home.run(&["project", "new", "--local", "bank", "--folder", "."]);
    let here = tab(home, "exec sleep 1000");
    let there = home.run(&["tab", "new", "bank", "--", "sleep", "1000"])["pane"]
        .as_u64()
        .unwrap();
    let way = way(home);
    let file = home.path.join("shop/a.txt");
    block_on(async {
        let mut one = Claude::starts(&way, process(home, here)).await;
        let mut other = Claude::starts(&way, process(home, there)).await;
        // One that Kea finds in no pane, so nobody knows its project.
        let mut nowhere = Claude::starts(&way, 1).await;
        for claude in [&mut one, &mut other, &mut nowhere] {
            claude.sees(Path::new(""), None, "").await;
        }
        let pane = editors.edit("shop/a.txt", &[]);
        let connection = crate::streams::open(home).await;
        let room = Some(crate::pictures::room((60, 20), (100, 30)));
        let mut person = crate::pictures::Window::attach(&connection, &pane, room).await;
        person.does(&["V"]).await;
        one.sees(&file, Some((0, 1)), "line 1").await;
        other.hears_nothing().await;
        nowhere.hears_nothing().await;
    });
}

/// Such as `~/work` for a folder on another disk. Neovim says the real path, and the project has the link.
#[test]
fn a_project_behind_a_link_is_the_same_for_the_picker_the_agents_and_claude() {
    let editors = Editors::new(&neovims()[0]);
    let home = &editors.home;
    fs::create_dir(home.path.join(".claude")).unwrap();
    let disk = home.path.join("disk");
    fs::create_dir(&disk).unwrap();
    for name in ["a.txt", "z.txt"] {
        fs::write(disk.join(name), "line 1\nline 2\n").unwrap();
    }
    std::os::unix::fs::symlink(&disk, home.path.join("work")).unwrap();
    home.run(&["project", "new", "--local", "work", "--folder", "work"]);
    let terminal = home.run(&["tab", "new", "work", "--", "sleep", "1000"])["pane"]
        .as_u64()
        .unwrap();
    let way = way(home);
    let is_z = |file: &Value| {
        let real = fs::canonicalize(file.as_str().unwrap()).unwrap();
        assert_eq!(real, disk.join("z.txt"), "{file}");
    };
    block_on(async {
        let mut claude = Claude::starts(&way, process(home, terminal)).await;
        claude.sees(Path::new(""), None, "").await;
        let first = terminal.to_string();
        let pane = home.run(&["edit", &first, "work/z.txt"])["pane"].to_string();
        let connection = crate::streams::open(home).await;
        let room = Some(crate::pictures::room((60, 20), (100, 30)));
        let mut person = crate::pictures::Window::attach(&connection, &pane, room).await;
        person.does(&["V"]).await;
        let shown = home.run(&["editor", "show"]);
        is_z(&shown["editor"]["file"]);
        // The open file is the first one.
        let picked = home.run(&["pick", "files", "", "--project", "work"]);
        is_z(&picked["rows"][0]["file"]);
        let file = PathBuf::from(shown["editor"]["file"].as_str().unwrap());
        claude.sees(&file, Some((0, 1)), "line 1").await;
    });
}

#[test]
fn claude_hears_what_the_language_servers_know_and_never_that_nothing_is_wrong_when_nobody_knows() {
    on_each(|folder| {
        let editors = Editors::new(folder);
        let home = &editors.home;
        let setup = setup_folder(home);
        fs::remove_file(setup.join("init.vim")).unwrap();
        fs::write(setup.join("init.lua"), include_str!("servers.lua")).unwrap();
        fs::create_dir(home.path.join(".claude")).unwrap();
        let terminal = tab(home, "exec sleep 1000");
        let way = way(home);
        // With what an address of the web would have to write in another way.
        let path = home.path.join("shop/ü %20#.pull");
        fs::write(&path, "good\n漢 bad\n").unwrap();
        editors.edit("shop/ü %20#.pull", &[]);
        fs::write(home.path.join("shop/plain.txt"), "x\n").unwrap();
        editors.edit("shop/plain.txt", &[]);
        let uri = format!("file://{}", path.display());
        block_on(async {
            let mut claude = Claude::starts(&way, process(home, terminal)).await;
            let model = || json!({"claudecode/toolUseId": "toolu_1"});
            let list = |said: &Value| -> Value {
                assert_eq!(said["isError"], Value::Null, "{said:#}");
                serde_json::from_str(said["content"][0]["text"].as_str().unwrap()).unwrap()
            };
            let bad = json!([{"uri": uri, "diagnostics": [{
                "message": "this is bad", "severity": "Error", "source": "test", "code": "B1",
                "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 5}},
            }]}]);
            // Without waiting for the first answer of the server, it can be late. So the model first.
            let said = claude.checks(json!({"uri": uri}), model()).await;
            assert_eq!(list(&said), bad);
            let said = claude
                .checks(json!({"uri": uri}), json!({"progressToken": 1}))
                .await;
            assert_eq!(list(&said), bad, "before an edit");
            fs::write(&path, "good\ngood\n").unwrap();
            let said = claude.checks(json!({}), json!({"progressToken": 2})).await;
            assert_eq!(
                list(&said),
                json!([{"uri": uri, "diagnostics": []}]),
                "after it"
            );
            // The other file has no server, and the list says so beside it.
            let beside = said["content"][1]["text"].as_str().unwrap();
            assert!(beside.contains("plain.txt: no server"), "{beside}");
            for (args, why) in [
                (
                    json!({"uri": format!("file://{}/shop/b.txt", home.path.display())}),
                    "not open",
                ),
                (json!({"uri": "file:///there/is/none"}), "no such file"),
                (json!({"uri": "https://example.org/a"}), "whole path"),
            ] {
                let said = claude.checks(args, model()).await;
                assert_eq!(said["isError"], true, "{said}");
                let text = said["content"][0]["text"].as_str().unwrap();
                assert!(text.contains(why), "{text}");
            }
            // Before its edit, it names a file that no editor has open, and then it hears what that broke.
            let lib = home.path.join("shop/lib.told");
            fs::write(&lib, "fine\n").unwrap();
            fs::write(home.path.join("shop/use.told"), "good\n").unwrap();
            editors.edit("shop/use.told", &[]);
            let args = json!({"uri": format!("file://{}", lib.display())});
            claude.checks(args, json!({"progressToken": 3})).await;
            fs::write(&lib, "breaks\n").unwrap();
            let said = claude.checks(json!({}), json!({"progressToken": 4})).await;
            let broken = list(&said).to_string();
            assert!(
                broken.contains("use.told") && broken.contains("this is bad"),
                "{broken}"
            );
            // One that is in no pane.
            let mut other = Claude::starts(&way, 1).await;
            let said = other.checks(json!({}), model()).await;
            assert!(said.to_string().contains("which pane"), "{said}");
            // Its pane ends while it still talks.
            home.run(&["pane", "end", &terminal.to_string()]);
            let said = claude.checks(json!({}), model()).await;
            assert_eq!(said["isError"], true, "{said}");
        });
    });
}

#[test]
fn the_lock_file_never_leads_to_nobody() {
    let (home, server) = home();
    let before = way(&home);
    server.kill();
    assert_eq!(locks(&home).len(), 1, "nobody could remove it");
    // The next server has the same port, so a Claude Code that runs finds it, and another token.
    let server = home.serve();
    let after = way(&home);
    assert_eq!(after.port, before.port);
    assert_ne!(after.token, before.token);
    block_on(async {
        assert!(Claude::enters(&before).await.is_none());
        assert!(Claude::enters(&after).await.is_some());
    });
    // Somebody removed it: the next program needs it.
    fs::remove_file(locks(&home).remove(0)).unwrap();
    tab(&home, "sleep 1000");
    assert_eq!(way(&home).token, after.token);

    server.kill();
    let other = std::net::TcpListener::bind(("127.0.0.1", before.port)).unwrap();
    let server = home.serve();
    let elsewhere = way(&home);
    assert_ne!(elsewhere.port, before.port);
    drop(other);
    home.run(&["server", "stop"]);
    drop(server);
    assert!(locks(&home).is_empty());

    // Another editor has the port by now, and its file is not ours.
    let lock = home
        .path
        .join(format!(".claude/ide/{}.lock", elsewhere.port));
    fs::write(&lock, r#"{"ideName":"Other"}"#).unwrap();
    home.run(&["settings", "set", "claude.link", "false"]);
    let _server = home.serve();
    assert_eq!(home.run(&["server", "show"])["claude"], "off");
    assert_eq!(locks(&home), [lock]);
    assert!(TcpStream::connect(("127.0.0.1", elsewhere.port)).is_err());
    let pane = tab(
        &home,
        r#"echo "port ${CLAUDE_CODE_SSE_PORT-none}"; exec sleep 1000"#,
    );
    shows(&home, pane, "port none");
}

#[test]
fn nobody_knows_what_a_wrong_file_wants_so_the_port_stays_closed() {
    let (home, server) = home();
    let port = way(&home).port;
    server.kill();
    let settings = home
        .path
        .join(format!(".config/kea-{}/settings.toml", home.profile()));
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, "[claude]\nlink = 'no'\n").unwrap();
    let _server = home.serve();
    let shown = home.run(&["server", "show"]);
    assert_eq!(shown["claude"], "failed");
    assert!(
        shown["claude_why"].as_str().unwrap().contains("line 2"),
        "{shown}"
    );
    assert!(locks(&home).is_empty());
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
}

#[test]
fn the_selection_goes_into_the_prompt_of_the_agent_that_the_person_means() {
    let editors = Editors::new(&neovims()[0]);
    let home = &editors.home;
    // An agent with a status, and `cat` for its prompt.
    let agent = || {
        tab(
            home,
            r#"printf '\033]7501;state=idle:app=pi\033\\ready\n'; exec cat"#,
        )
    };
    let first = agent();
    shows(home, first, "ready");
    assert_eq!(home.fails(&["editor", "mention"]).1, "no_editor");
    let shop = home.path.join("shop");
    fs::write(shop.join("two words.txt"), "one\ntwo\nthree\n").unwrap();
    let pane = editors.edit("shop/two words.txt", &[]);
    let plain = editors.edit("shop/a.txt", &[]);
    block_on(async {
        let connection = crate::streams::open(home).await;
        let room = || Some(crate::pictures::room((60, 20), (100, 30)));
        let mut person = crate::pictures::Window::attach(&connection, &pane, room()).await;
        person.does(&["j", "V", "j"]).await;
        eventually("it is seen", || {
            home.client()
                .state()
                .seen
                .is_some_and(|seen| seen.selection.is_some())
        });
        let text = format!("@\"{}#L2-3\" ", shop.join("two words.txt").display());
        let said = home.run(&["editor", "mention"]);
        assert_eq!(said, json!({"pane": first, "text": text}));

        let second = agent();
        shows(home, second, "ready");
        assert_eq!(
            home.fails(&["editor", "mention"]).1,
            "no_such_pane",
            "two, and nobody was talked to"
        );
        let mut talks = connection
            .attach(
                kea_client::PaneName::Id(kea_client::PaneId(second)),
                None,
                None,
            )
            .await
            .unwrap();
        talks.input.send(b"x").await;
        // It goes out while this waits.
        sleep(Duration::from_millis(300)).await;
        eventually("it is the one", || {
            home.kea(&["editor", "mention", "--json"]).status.success()
        });
        let mut other = crate::pictures::Window::attach(&connection, &plain, room()).await;
        other.does(&["l"]).await;
        let file = shop.join("a.txt").display().to_string();
        eventually("the other file is seen", || {
            let said = home.run(&["editor", "mention"]);
            assert_eq!(said["pane"], second);
            said["text"] == format!("@{file} ")
        });
        let said = home.run(&["editor", "mention", &first.to_string()]);
        assert_eq!(said["pane"], first);
        let captured = home.run(&["capture", &first.to_string()]).to_string();
        assert!(captured.contains("two words.txt#L2-3"), "{captured}");
    });
}
