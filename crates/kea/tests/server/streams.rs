//! Terminals that clients show: many over one connection, and clients that are slow, gone, or two
//! at once.

use std::fs;
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use kea_client::{
    Connection, Error, Exit, Goes, ImageStep, Input, LinkIs, News, Output, PaneId, PaneName,
    Reason, Role, Size, StateCopy, Stream, Text,
};
use kea_protocol::client::{
    Ask, EARLIER_BYTES, EARLIER_ROWS, Event, FromServer, RequestId, StreamId, Tell, WINDOW,
};
use kea_protocol::client::{encode_input, encode_output};
#[cfg(target_os = "linux")]
use kea_protocol::frame;
use kea_term::{Image, ImageHas, Screen, Wrapped};
use serde_json::json;
#[cfg(target_os = "linux")]
use tokio::time::Instant;
use tokio::time::{sleep, timeout};

#[cfg(target_os = "linux")]
use crate::client::Server;
use crate::client::{Home, LIMIT, eventually};
#[cfg(target_os = "linux")]
use crate::screens::home_alone;
use crate::screens::{home, shows, signal, texts};
use crate::split::LOOK;
use crate::workers::tab;

pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    // Longer than one wait inside, which says what never came.
    let future = async { timeout(LIMIT * 2, future).await.expect("it never ends") };
    runtime.enable_all().build().unwrap().block_on(future)
}

pub fn size(cols: u16, rows: u16) -> Size {
    Size {
        cols: cols.try_into().unwrap(),
        rows: rows.try_into().unwrap(),
        cell_width: 0,
        cell_height: 0,
    }
}

pub async fn open(home: &Home) -> Connection {
    Connection::open(&home.socket(), Role::App).await.unwrap()
}

/// A client that draws what comes, as the app will.
pub struct View {
    screen: Screen,
    size: Size,
    pub output: Output,
    pub input: Input,
    /// How many times it began again.
    begins: usize,
    /// As the window does.
    takes_names: bool,
}

impl View {
    pub async fn attach(connection: &Connection, pane: u64, own: Option<Size>) -> View {
        let pane = PaneName::Id(PaneId(pane));
        let Stream { output, input } = connection.attach(pane, own, None).await.unwrap();
        View {
            screen: Screen::new(80, 24).unwrap(),
            size: size(80, 24),
            output,
            input,
            begins: 0,
            takes_names: false,
        }
    }

    /// Takes the next news, and gives those that draw nothing.
    pub async fn next(&mut self) -> Option<News> {
        match self.output.next().await.unwrap() {
            News::Screen { size, .. } => {
                self.screen = Screen::new(size.cols.get(), size.rows.get()).unwrap();
                if self.takes_names {
                    self.screen.take_names();
                }
                self.size = size;
                self.begins += 1;
            }
            News::Output(bytes) => drop(self.screen.write(&bytes)),
            News::Size(size) => {
                let (cols, rows) = (size.cols.get(), size.rows.get());
                self.screen.resize(cols, rows, (0, 0)).unwrap();
                self.size = size;
            }
            other => return Some(other),
        }
        None
    }

    pub fn modes(&self) -> Vec<u8> {
        self.screen.modes().unwrap()
    }

    pub fn rows(&self) -> Vec<String> {
        let mut rows = self.screen.shown(0, Wrapped::Rows).unwrap().screen;
        rows.retain(|row| !row.is_empty());
        rows
    }

    pub async fn until(&mut self, so: impl Fn(&[String]) -> bool) {
        while !so(&self.rows()) {
            assert_eq!(self.next().await, None, "{:?}", self.rows());
        }
    }

    pub async fn shows(&mut self, text: &str) {
        self.until(|rows| rows.iter().any(|row| row == text)).await;
    }

    async fn has_size(&mut self, cols: u16, rows: u16) {
        while (self.size.cols.get(), self.size.rows.get()) != (cols, rows) {
            assert_eq!(self.next().await, None);
        }
    }
}

/// The screen as the server has it.
async fn captured(connection: &Connection, pane: u64) -> Vec<String> {
    let serde_json::Value::Object(args) = json!({ "pane": pane }) else {
        unreachable!()
    };
    let called = connection.call("pane.capture".to_owned(), args).await;
    let called = called.unwrap();
    texts(&called.result["screen"])
}

/// The picture and what comes after it fit: nothing is missing, and nothing is there twice.
#[test]
fn a_picture_goes_on_without_a_gap() {
    let (home, _server) = home();
    let script = r#"until [ -e "$0go" ]; do sleep 0.02; done
        n=0; while [ $n -lt 8000 ]; do seq $((n+1)) $((n+80)); n=$((n+80)); done; sleep 1000"#;
    let pane = tab(&home, script);
    block_on(async {
        let connection = open(&home).await;
        fs::write(home.path.join("go"), "").unwrap();
        let mut views = Vec::new();
        for _ in 0..40 {
            views.push(View::attach(&connection, pane, None).await);
            // The first news, or all would begin at the same place.
            views.last_mut().unwrap().next().await;
        }
        for view in &mut views {
            view.shows("8000").await;
            let shown = view.screen.shown(10_000, Wrapped::Rows).unwrap();
            let rows = [shown.before.unwrap(), shown.screen].concat();
            let numbers = rows.iter().filter(|row| !row.is_empty());
            let numbers: Vec<u64> = numbers.map(|row| row.parse().unwrap()).collect();
            let gap = numbers.windows(2).find(|pair| pair[0] + 1 != pair[1]);
            assert_eq!(gap, None);
        }
        assert_eq!(views[0].rows(), captured(&connection, pane).await);
    });
}

/// A window that comes late gets the text first, with the name of the image, and then its pixels in pieces. So does one
/// that comes while the program sends it.
#[test]
fn an_image_comes_to_a_client_that_is_late() {
    let (home, _server) = home();
    // Noise, so that its PNG is longer than one piece.
    let noise = (0..200_u32 * 200 * 4).scan(1_u32, |last, _| {
        *last = last.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        Some((*last >> 24) as u8)
    });
    let image = Image {
        width: 200,
        height: 200,
        rgba: noise.collect(),
    };
    let data = BASE64_STANDARD.encode(&image.rgba);
    let (first, rest) = data.split_at(4096);
    let mut chunks: Vec<_> = (rest.as_bytes().chunks(4096))
        .map(|chunk| format!("\x1b_Gm=1;{}\x1b\\", str::from_utf8(chunk).unwrap()))
        .collect();
    let last = chunks.pop().unwrap().replace("m=1", "m=0");
    let begin = format!("\x1b_Ga=T,U=1,q=2,f=32,s=200,v=200,c=2,r=1,i=5,m=1;{first}\x1b\\");
    fs::write(home.path.join("begin"), begin + &chunks.concat()).unwrap();
    fs::write(home.path.join("last"), last).unwrap();
    let script = r#"cat "$0begin"; echo half; until [ -e "$0go" ]; do sleep 0.02; done
        cat "$0last"; printf '\033[38;5;5m\364\216\273\256\n'; echo whole; sleep 1000"#;
    let pane = tab(&home, script);
    shows(&home, pane, "half");
    block_on(async {
        let connection = open(&home).await;
        let attach = || async {
            let mut view = View::attach(&connection, pane, None).await;
            view.takes_names = true;
            view
        };
        let mut early = attach().await;
        early.shows("half").await;
        fs::write(home.path.join("go"), "").unwrap();
        early.shows("whole").await;
        let mut late = attach().await;
        late.shows("whole").await;
        for mut view in [early, late] {
            // The one that saw only half of it gets another picture.
            while view.screen.images().unwrap().is_empty() {
                assert_eq!(view.next().await, None);
            }
            let Some(ImageHas::Name(name)) = view.screen.image(5).unwrap() else {
                panic!("it came whole");
            };
            assert_eq!(name, image.name());
            let before = view.output.before();
            let png = before.image(name.to_string()).await.unwrap().unwrap();
            assert!(png.len() > kea_protocol::client::IMAGE_PIECE);
            assert_eq!(Image::from_png(&png), Ok(image.clone()));
            for wrong in ["0".repeat(32), "../../etc/passwd".to_owned()] {
                let refused = before.image(wrong).await;
                assert!(
                    matches!(refused, Err(Error::Refused(why)) if why.reason == Reason::NoScreen)
                );
            }
        }
    });
}

#[test]
fn a_command_opens_an_image_in_the_window_where_the_person_typed_last() {
    let (home, _server) = home();
    // Red, green, red again, and blue. The first one scrolls away.
    let image =
        |id: u8, pixel: &str| format!("\\033_Ga=T,q=2,f=32,s=1,v=1,i={id};{pixel}\\033\\\\\\n");
    let all = [
        image(5, "/wAA/w=="),
        r"\n".repeat(60),
        image(6, "AP8A/w=="),
        image(7, "/wAA/w=="),
        image(8, "AAD//w=="),
    ];
    let pane = tab(
        &home,
        &format!("printf '{}'; echo shown; exec cat", all.concat()),
    );
    shows(&home, pane, "shown");
    let id = pane.to_string();
    let has = home.run(&["image", "list", &id]);
    let has = has["images"].as_array().unwrap();
    assert_eq!(has.len(), 3, "{has:?}");
    assert_eq!(has[1]["number"], 2);
    let names: Vec<_> = (has.iter())
        .map(|one| one["image"].as_str().unwrap().to_owned())
        .collect();
    let (_, _, why) = home.fails(&["image", "open", &id, "--number", "4"]);
    assert!(why.contains("no image 4"), "{why}");
    block_on(async {
        let window = open(&home).await;
        window.looks(LOOK);
        // An answer comes after the look got there.
        window.commands().await.unwrap();
        let (mut steps, mut tabs) = (window.image_steps(), window.shows());
        let opens = |image: &String| ImageStep::Open {
            pane: PaneId(pane),
            image: image.clone(),
        };
        for (args, step) in [
            (&["open", &id][..], opens(&names[2])),
            (&["open", &id, "--number", "1"], opens(&names[0])),
            (&["open", &id, "--to", "next"], ImageStep::Next),
            (&["close"], ImageStep::Close),
        ] {
            home.run(&[&["image"], args].concat());
            let came = timeout(LIMIT, steps.recv()).await;
            assert_eq!(came.expect("it comes").unwrap(), step);
        }
        assert!(tabs.borrow_and_update().is_some(), "its tab shows first");
        for (args, page) in [
            (&["show", "board"][..], Some("board".to_owned())),
            (&["close"], None),
        ] {
            home.run(&[&["page"], args].concat());
            let came = timeout(LIMIT, tabs.changed()).await;
            came.expect("it comes").unwrap();
            let account = None;
            assert_eq!(
                *tabs.borrow_and_update(),
                Some(Goes::Page { page, account })
            );
        }
        let mut links = window.links();
        let text = home.path.join("notes.txt");
        // More than one piece.
        let says = "a line\n".repeat(20_000);
        std::fs::write(&text, &says).unwrap();
        let text = text.to_str().unwrap();
        for (target, is) in [
            ("https://a.test/x", None),
            ("mailto:me@a.test", None),
            ("/", Some(LinkIs::Folder)),
            // Without a pane, the window chooses one, and asks for the same place.
            (&format!("{text}:20:5"), Some(LinkIs::Text)),
        ] {
            home.run(&["link", "open", target]);
            let came = timeout(LIMIT, links.recv()).await;
            assert_eq!(came.expect("it comes").unwrap(), (target.to_owned(), is));
        }
        let came = window.file(Text::Utf8(text.to_owned()), |_| ()).await;
        assert_eq!(came, Ok(says.into_bytes()));
        assert!(
            window
                .file(Text::Utf8("/no/such/file".to_owned()), |_| ())
                .await
                .is_err()
        );
        for wrong in ["vscode://x", "javascript:x", "/no/such/file"] {
            home.fails(&["link", "open", wrong]);
        }
        let (_, _, why) = home.fails(&["page", "show", "pulls"]);
        assert!(
            why.contains("no plugin 'pulls' with a page is on this computer"),
            "{why}"
        );
    });
}

/// The state says that a pane is there before its program has started.
#[test]
fn a_client_can_attach_as_soon_as_it_hears_of_a_pane() {
    let (home, _server) = home();
    let pane = tab(&home, "exec cat");
    block_on(async {
        let connection = open(&home).await;
        let mut changes = connection.subscribe(None).await.unwrap();
        let mut copy = StateCopy::default();
        let mut known = vec![PaneId(pane)];
        for _ in 0..5 {
            let args = json!({ "pane": pane, "program": ["sh", "-c", "echo here; exec cat"] });
            let args = args.as_object().unwrap().clone();
            let (other, split) = (connection.clone(), "pane.split".to_owned());
            let split = tokio::spawn(async move { other.call(split, args).await });
            let new = loop {
                copy.apply(changes.next().await.unwrap()).unwrap();
                let tabs = copy.projects().iter().flat_map(|project| &project.tabs);
                let mut panes = tabs.flat_map(|tab| crate::panes(&tab.layout, None));
                if let Some(new) = panes.find(|pane| !known.contains(&pane.id)) {
                    break new.id;
                }
            };
            known.push(new);
            View::attach(&connection, new.0, None)
                .await
                .shows("here")
                .await;
            split.await.unwrap().unwrap();
        }
    });
}

#[test]
fn one_connection_types_into_many_panes_and_runs_commands() {
    let (home, _server) = home();
    let panes: Vec<_> = (0..20).map(|_| tab(&home, "exec cat")).collect();
    block_on(async {
        let connection = open(&home).await;
        let mut views = Vec::new();
        for pane in &panes {
            views.push(View::attach(&connection, *pane, None).await);
        }
        for (n, view) in views.iter_mut().enumerate() {
            view.input.send(format!("I am {n}\r").as_bytes()).await;
        }
        let commands = connection.commands().await.unwrap();
        assert!(commands.iter().any(|command| command.name == "agent.list"));
        for (n, view) in views.iter_mut().enumerate() {
            let line = format!("I am {n}");
            // The echo, and what `cat` wrote.
            view.until(|rows| rows == [line.clone(), line.clone()])
                .await;
        }
    });
}

/// More than the windows, in both directions at once.
#[test]
fn much_input_goes_through_whole() {
    const LEN: usize = 600_000;
    let (home, _server) = home();
    let script =
        r#"stty raw -echo; echo > "$0ready"; head -c 600000 | tee "$0got" | tr a b; sleep 9"#;
    let pane = tab(&home, script);
    eventually("it is raw", || home.path.join("ready").exists());
    block_on(async {
        let connection = open(&home).await;
        let mut stream = View::attach(&connection, pane, None).await;
        let text: Vec<u8> = (0..LEN).map(|n| b"abcdefg"[n % 7]).collect();
        let (mut all, mut b) = (0, false);
        let View { output, input, .. } = &mut stream;
        let send = input.send(&text);
        let read = async {
            while all < LEN {
                match output.next().await.unwrap() {
                    News::Output(bytes) => {
                        b |= bytes.contains(&b'b');
                        all += bytes.len();
                    }
                    News::Screen { .. } => {}
                    other => panic!("{other:?}"),
                }
            }
        };
        tokio::join!(send, read);
        assert!(b);
        let got = home.path.join("got");
        eventually("all of it is there", || fs::read(&got).unwrap() == text);
    });
}

#[test]
fn a_client_that_sends_too_much_loses_only_that_stream() {
    let (home, server) = home();
    let pane = tab(&home, "exec sleep 1000");
    let mut client = server.client();
    let attach = |stream| Ask::Attach {
        stream: StreamId(stream),
        pane: PaneName::Id(PaneId(pane)),
        size: None,
        from: None,
    };
    client.ask(&attach(1)).unwrap();
    // In one frame, so the server cannot have passed a part on.
    client.send(&encode_input(StreamId(1), &vec![b'x'; WINDOW as usize + 1]).unwrap());
    loop {
        match client.next().unwrap() {
            FromServer::Event(Event::Over { stream, reason, .. }) => {
                assert_eq!((stream, reason), (StreamId(1), Reason::InvalidRequest));
                break;
            }
            FromServer::Event(Event::Screen { .. }) | FromServer::Output(_) => {}
            other => panic!("{other:?}"),
        }
    }
    // What still comes for it means nothing, and its number is used up.
    client.send(&encode_input(StreamId(1), b"x").unwrap());
    let stream = StreamId(1);
    for tell in [Tell::Show { stream }, Tell::Detach { stream }] {
        client.send(&tell.encode().unwrap());
    }
    // A frame that only the server sends, and one that is cut.
    client.send(&encode_output(stream, b"x").unwrap());
    assert!(matches!(client.next(), Some(FromServer::Refused(_))));
    client.frame(7, b"abc");
    assert!(matches!(client.next(), Some(FromServer::Refused(_))));
    assert_eq!(client.ask(&attach(1)), Err(Reason::InvalidParams));
    client.ask(&attach(2)).unwrap();
}

#[test]
fn what_cannot_be_shown_is_refused() {
    let (home, _server) = home();
    let empty = home.call(&["tab", "new", "shop"])["pane"].as_u64().unwrap();
    let pane = tab(&home, "exec sleep 1000");
    block_on(async {
        let connection = open(&home).await;
        let own = |own: &str| PaneName::Text(own.to_owned());
        let too_large = Some(size(1001, 24));
        for (pane, size, reason) in [
            (PaneName::Id(PaneId(99)), None, Reason::NoSuchPane),
            (PaneName::Id(PaneId(empty)), None, Reason::NoTerminal),
            (own("nonsense"), None, Reason::NoSuchPane),
            (own("3@01234567"), None, Reason::OtherKea),
            (PaneName::Id(PaneId(pane)), too_large, Reason::InvalidParams),
        ] {
            match connection.attach(pane.clone(), size, None).await {
                Err(Error::Refused(refused)) => assert_eq!(refused.reason, reason, "{pane:?}"),
                Err(e) => panic!("{pane:?}: {e}"),
                Ok(_) => panic!("{pane:?} is shown"),
            }
        }
    });
}

// ---- The rows before the picture ----

/// All rows before the picture that the stream has now, in parts, as a client puts them together.
pub async fn earlier(view: &View) -> Vec<String> {
    let (before, mut parts) = (view.output.before(), Vec::new());
    loop {
        let part = before.next(view.begins as u64, parts.len() as u64).await;
        let part = part.unwrap();
        assert!(part.rows <= EARLIER_ROWS && part.output.len() <= EARLIER_BYTES);
        if part.rows > 0 {
            let mut screen = Screen::new(part.cols.get(), 1).unwrap();
            screen.write(part.output.as_bytes());
            let shown = screen.shown(usize::MAX, Wrapped::Rows).unwrap();
            parts.push([shown.before.unwrap(), shown.screen].concat());
            assert_eq!(parts.last().unwrap().len() as u64, part.rows);
        }
        if part.more == 0 {
            return parts.into_iter().rev().flatten().collect();
        }
    }
}

pub fn numbers(range: std::ops::RangeInclusive<u32>) -> Vec<String> {
    range.map(|n| n.to_string()).collect()
}

#[test]
fn a_client_gets_the_rows_from_before_its_picture_in_parts() {
    let (home, server) = home();
    // More after the picture, then `clear`, and a full-screen program.
    let script = r#"wait() { until [ -e "$0$1" ]; do sleep 0.02; done; }
        seq 5000; wait more; seq 5001 5100; wait clear; printf '\033[H\033[2J\033[3Jcleared\n'
        seq 300; printf '\033[?1049hfull'; wait leave; printf '\033[?1049l'; echo left; sleep 1000"#;
    let pane = tab(&home, script);
    shows(&home, pane, "5000");
    let go = |name: &str| fs::write(home.path.join(name), "").unwrap();
    // The next server has them from the worker.
    drop(server);
    let _server = home.serve();
    block_on(async {
        let connection = open(&home).await;
        let mut view = View::attach(&connection, pane, None).await;
        view.shows("5000").await;
        // The screen has 23 of them, and the empty row of the cursor.
        let all = earlier(&view).await;
        assert!(all == numbers(1..=4977), "{} rows", all.len());
        go("more");
        view.shows("5100").await;
        assert_eq!(earlier(&view).await.len(), 4977, "the same picture");

        // Never more than asked, whatever a client asks for.
        let before = view.output.before();
        let first = before.next(1, 0).await.unwrap();
        assert_eq!(first.rows + first.more, 4977);
        let second = before.next(1, 1).await.unwrap();
        assert_eq!(second.rows + second.more, first.more);
        assert_eq!(before.next(1, 0).await.unwrap(), first, "it can ask again");
        for (picture, part) in [(0, 0), (2, 0), (u64::MAX, 0), (1, 2), (1, u64::MAX)] {
            let refused = before.next(picture, part).await;
            assert!(matches!(refused, Err(Error::Refused(r)) if r.reason == Reason::NoScreen));
        }

        go("clear");
        view.shows("full").await;
        // The program covers them, also for a client that comes now.
        let mut late = View::attach(&connection, pane, None).await;
        late.shows("full").await;
        assert!(late.output.before().next(1, 0).await.is_err());
        go("leave");
        view.shows("left").await;
        assert!(earlier(&view).await.is_empty(), "they are cleared");
        // It needs a picture without that program.
        late.shows("left").await;
        late.output.show();
        while late.begins < 2 {
            late.next().await;
        }
        let rows = earlier(&late).await;
        assert_eq!(rows[..2], ["cleared", "1"]);
        late.shows("left").await;
        assert_eq!([rows, late.rows()].concat().len(), 302);
    });
}

// ---- The size ----

/// It asks again and again. A trap on `WINCH` is not enough: bash can lose a signal that comes while
/// it still runs the trap of the one before, also without Kea.
pub const SIZES: &str = r#"while :; do
    now=$(stty size); [ "$now" = "$old" ] || echo "$now"; old=$now; sleep 0.05
done"#;

#[test]
fn the_client_that_used_a_pane_last_gives_the_size() {
    let (home, _server) = home();
    let pane = tab(&home, SIZES);
    block_on(async {
        let (one, two) = (open(&home).await, open(&home).await);
        let mut looks = View::attach(&one, pane, None).await;
        looks.shows("24 80").await;
        let mut first = View::attach(&one, pane, Some(size(100, 30))).await;
        first.shows("30 100").await;
        let mut second = View::attach(&two, pane, Some(size(60, 20))).await;
        for view in [&mut looks, &mut first, &mut second] {
            view.has_size(60, 20).await;
            view.shows("20 60").await;
        }
        // Whoever types uses it. One that only looks never gives a size.
        first.input.send(b"x").await;
        second.has_size(100, 30).await;
        looks.input.send(b"x").await;
        second.input.resize(size(61, 21));
        first.has_size(61, 21).await;
        // The one before it takes over, and the last one leaves the size.
        drop(second);
        first.has_size(100, 30).await;
        home.run(&["pane", "set-size", &pane.to_string(), "90", "25"]);
        first.has_size(90, 25).await;
        first.input.send(b"x").await;
        first.has_size(100, 30).await;
        drop(first);
        sleep(Duration::from_millis(500)).await;
        assert_eq!(connection_size(&one, pane).await, (100, 30));
        looks.has_size(100, 30).await;
    });
}

async fn connection_size(connection: &Connection, pane: u64) -> (u64, u64) {
    let serde_json::Value::Object(args) = json!({ "pane": pane }) else {
        unreachable!()
    };
    let found = connection.call("pane.capture".to_owned(), args).await;
    let found = found.unwrap().result;
    (
        found["cols"].as_u64().unwrap(),
        found["rows"].as_u64().unwrap(),
    )
}

// ---- Ends ----

#[test]
fn the_end_of_a_program_comes_after_its_output() {
    let (home, _server) = home();
    let script = r#"until [ -e "$0go" ]; do sleep 0.02; done; seq 5000; echo last; exit 7"#;
    let pane = tab(&home, script);
    block_on(async {
        let connection = open(&home).await;
        let mut before = View::attach(&connection, pane, None).await;
        fs::write(home.path.join("go"), "").unwrap();
        let ended = |view: &View| assert_eq!(view.rows().last().unwrap(), "last");
        let news = loop {
            if let Some(news) = before.next().await {
                break news;
            }
        };
        assert_eq!(news, News::Ended(Exit::Code(7)));
        ended(&before);
        // Also for one that comes later.
        let mut after = View::attach(&connection, pane, None).await;
        let news = loop {
            if let Some(news) = after.next().await {
                break news;
            }
        };
        assert_eq!(news, News::Ended(Exit::Code(7)));
        ended(&after);
        // And when the pane goes, the stream is over.
        home.run(&["pane", "end", &pane.to_string()]);
        for view in [&mut before, &mut after] {
            let news = view.next().await;
            assert!(
                matches!(
                    news,
                    Some(News::Over {
                        reason: Reason::NoSuchPane,
                        ..
                    })
                ),
                "{news:?}"
            );
        }
    });
}

#[test]
fn a_server_that_ends_says_so_and_a_killed_one_is_lost() {
    let (home, server) = home();
    let pane = tab(&home, "exec yes");
    block_on(async {
        let connection = open(&home).await;
        let mut view = View::attach(&connection, pane, None).await;
        view.shows("y").await;
        home.run(&["server", "stop"]);
        let news = loop {
            if let Some(news) = view.next().await {
                break news;
            }
        };
        assert!(
            matches!(
                news,
                News::Over {
                    reason: Reason::Stopped,
                    ..
                }
            ),
            "{news:?}"
        );
        drop(server);

        let server = home.serve();
        let connection = open(&home).await;
        let mut view = View::attach(&connection, pane, None).await;
        view.shows("y").await;
        server.kill();
        let error = loop {
            match view.output.next().await {
                Ok(_) => {}
                Err(error) => break error,
            }
        };
        assert!(matches!(error, Error::Ended(_)), "{error:?}");
        assert!(matches!(connection.commands().await, Err(Error::Ended(_))));
    });
}

/// The pane is still there, so the reason is the same as in all commands.
#[test]
fn a_killed_worker_ends_a_stream_with_its_reason() {
    let (home, _server) = home();
    let pane = tab(&home, r#"echo $PPID > "$0worker"; echo old; exec cat"#);
    block_on(async {
        let connection = open(&home).await;
        let mut view = View::attach(&connection, pane, None).await;
        view.shows("old").await;
        let worker = fs::read_to_string(home.path.join("worker")).unwrap();
        signal(worker.trim(), "-KILL");
        let news = loop {
            if let Some(news) = view.next().await {
                break news;
            }
        };
        let News::Over { reason, .. } = news else {
            panic!("{news:?}");
        };
        assert_eq!(reason, Reason::NoWorker);
    });
}

/// The clients of a server that lives must not notice that its connection to a worker was new.
#[test]
fn a_reset_and_a_stopped_worker_leave_a_right_screen() {
    let (home, _server) = home();
    let script = r#"echo $PPID > "$0worker"; echo old; exec cat"#;
    let pane = tab(&home, script);
    shows(&home, pane, "old");
    block_on(async {
        let connection = open(&home).await;
        let mut view = View::attach(&connection, pane, None).await;
        view.shows("old").await;
        home.run(&["pane", "reset", &pane.to_string()]);
        view.until(<[_]>::is_empty).await;
        // Output has times in steps of 250 ms, and what is not surely new is left out.
        sleep(Duration::from_millis(300)).await;
        let worker = fs::read_to_string(home.path.join("worker")).unwrap();
        signal(worker.trim(), "-STOP");
        view.input.send(b"new\r").await;
        sleep(Duration::from_millis(100)).await;
        signal(worker.trim(), "-CONT");
        view.until(|rows| rows == ["new", "new"]).await;
        assert_eq!(view.rows(), captured(&connection, pane).await);
    });
}

// ---- Slow clients ----

/// Or an echo would wait for a frame of each other stream.
#[test]
fn the_stream_that_somebody_types_into_gets_every_second_turn() {
    const STREAMS: u64 = 10;
    let (home, server) = home();
    // A picture of many frames, and then nothing more.
    let script = r#"stty -echo; until [ "$(stty size)" = "60 300" ]; do sleep 0.02; done
        perl -e 'for $r (1..60) { print "\e[$r;1H"; for $c (1..300) {
            printf "\e[38;2;%d;%d;%d;48;2;%d;%d;%dmx", $r, $c % 256, 9, $c % 256, 9, $r } }'
        : > "$0drawn"; exec sleep 1000"#;
    let pane = tab(&home, script);
    home.run(&["pane", "set-size", &pane.to_string(), "300", "60"]);
    eventually("it is drawn", || home.path.join("drawn").exists());
    // This waits for all of the output.
    home.run(&["capture", &pane.to_string()]);
    let mut client = server.client();
    for stream in 1..=STREAMS {
        let attach = Ask::Attach {
            stream: StreamId(stream),
            pane: PaneName::Id(PaneId(pane)),
            size: None,
            from: None,
        };
        // Not `ask`: the output of the others comes before the answer.
        let id = RequestId::Number(stream);
        client.send(&attach.encode(&id).unwrap());
    }
    // Nothing is read, so the connection is full, and each stream has more than its window.
    std::thread::sleep(Duration::from_millis(500));
    let typed = StreamId(STREAMS);
    client.send(&encode_input(typed, b"x").unwrap());
    std::thread::sleep(Duration::from_millis(200));
    // The streams in the order of their output, until the windows are full.
    let mut order = Vec::new();
    let mut left = STREAMS * WINDOW;
    while left > 0 {
        if let FromServer::Output(output) = client.next().expect("the server is there") {
            left -= output.bytes.len() as u64;
            order.push(output.stream);
        }
    }
    let last = order.iter().rposition(|stream| *stream == typed).unwrap();
    println!("the last one is number {last} of {}", order.len());
    // With the same turns for all, it would be at the very end.
    assert!(last < order.len() * 3 / 4, "{last} of {}", order.len());
}

/// The memory of a process that is its own, in KiB.
#[cfg(target_os = "linux")]
fn memory(server: &Server) -> u64 {
    let status = fs::read_to_string(format!("/proc/{}/status", server.process.id())).unwrap();
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("RssAnon:"));
    line.unwrap()
        .trim()
        .trim_end_matches(" kB")
        .parse()
        .unwrap()
}

/// Only the last size counts, so nothing piles up, and nobody waits for the others.
#[cfg(target_os = "linux")]
#[test]
fn a_flood_of_sizes_piles_up_nowhere() {
    let (home, server) = home_alone();
    let pane = tab(&home, SIZES);
    let mut client = server.client();
    let stream = StreamId(1);
    let attach = Ask::Attach {
        stream,
        pane: PaneName::Id(PaneId(pane)),
        size: Some(size(80, 24)),
        from: None,
    };
    client.ask(&attach).unwrap();
    let resize = |cols| {
        let size = size(cols, 24);
        Tell::Resize { stream, size }.encode().unwrap()
    };
    let two = [resize(81), resize(82)].concat().repeat(500);
    let before = memory(&server);
    let until = Instant::now() + Duration::from_secs(2);
    let mut sent = 0;
    while Instant::now() < until {
        client.send(&two);
        sent += 1000;
    }
    client.send(&resize(90));
    let most = memory(&server);
    let begin = Instant::now();
    home.run(&["capture", &pane.to_string()]);
    let took = begin.elapsed();
    println!("{sent} sizes: {before} KiB, then {most} KiB, and a capture in {took:?}");
    assert!(most < before + (8 << 10), "{before} KiB, then {most} KiB");
    assert!(took < Duration::from_secs(1), "{took:?}");
    shows(&home, pane, "24 90");
}

/// One that takes nothing, and one that takes 1 KiB in a second, both beside a flood that a good
/// client also shows.
#[cfg(target_os = "linux")]
#[test]
fn a_slow_client_costs_little_and_gets_the_present_screen() {
    let (home, server) = home_alone();
    // Numbers, so that an old screen is seen.
    let flood = tab(
        &home,
        r#"seq 1 100000000 & echo $! > "$0flood"; wait; sleep 1000"#,
    );
    let quiet = tab(&home, "exec cat");
    let attach = |stream| Ask::Attach {
        stream: StreamId(stream),
        pane: PaneName::Id(PaneId(flood)),
        size: None,
        from: None,
    };
    // Everything that this client has takes nothing: also the socket is full then.
    let mut stopped = server.client();
    for stream in 1..=4 {
        let id = RequestId::Number(stream);
        stopped.send(&attach(stream).encode(&id).unwrap());
    }
    let seconds = if std::env::var_os("KEA_TEST_LONG").is_some() {
        10
    } else {
        3
    };
    let worst = block_on(async {
        let slow = open(&home).await;
        let mut slow = View::attach(&slow, flood, None).await;
        let good = open(&home).await;
        let mut fast = View::attach(&good, flood, None).await;
        let mut typist = View::attach(&good, quiet, None).await;
        typist.next().await;
        // The first pictures are made.
        sleep(Duration::from_millis(500)).await;
        let before = memory(&server);
        let until = Instant::now() + Duration::from_secs(seconds);
        let (mut worst, mut most) = (Duration::ZERO, 0);
        let mut keys = 0;
        while Instant::now() < until {
            if keys % 10 == 0 {
                // About 1 KiB in a second, in pieces of the server.
                let _ = timeout(Duration::ZERO, slow.next()).await;
            }
            keys += 1;
            let begin = Instant::now();
            typist.input.send(b"x").await;
            let echo = async {
                loop {
                    tokio::select! {
                        news = typist.output.next() => {
                            if let News::Output(_) = news.unwrap() { break }
                        }
                        _ = fast.next() => {}
                    }
                }
            };
            echo.await;
            worst = worst.max(begin.elapsed());
            most = most.max(memory(&server));
            let rest = sleep(Duration::from_millis(50));
            tokio::pin!(rest);
            loop {
                tokio::select! {
                    () = &mut rest => break,
                    _ = fast.next() => {}
                }
            }
        }
        println!("memory: {before} KiB before, {most} KiB at most; worst key {worst:?}");
        assert!(most < before + (8 << 10), "{before} KiB, then {most} KiB");

        // The flood ends, and the slow one reads again: at the end it has the present screen, and
        // it did not get all that was between.
        let flood_is = fs::read_to_string(home.path.join("flood")).unwrap();
        signal(flood_is.trim(), "-KILL");
        sleep(Duration::from_millis(300)).await;
        let present = captured(&good, flood).await;
        slow.until(|rows| rows == present).await;
        assert!(slow.begins >= 2, "it began {} times", slow.begins);
        worst
    });
    assert!(worst < Duration::from_secs(1), "a key took {worst:?}");
    // The one that never read is still served.
    let mut screens = 0;
    while screens < 4 {
        match frame::read(&mut stopped.stream, &mut Vec::new()).unwrap() {
            Some(frame) if frame.kind == 6 => {}
            Some(frame) => match FromServer::decode(frame).unwrap() {
                FromServer::Event(Event::Screen { .. }) => screens += 1,
                FromServer::Answer { .. } => {}
                other => panic!("{other:?}"),
            },
            None => panic!("the server closed the connection"),
        }
    }
}

/// Else a client that loses the connection must say that keys are lost that arrived long ago.
#[test]
fn a_client_learns_that_a_few_keys_arrived() {
    let (home, _server) = home();
    let pane = tab(&home, "stty raw -echo; echo ready; exec sleep 1000");
    shows(&home, pane, "ready");
    block_on(async {
        let connection = open(&home).await;
        let mut view = View::attach(&connection, pane, None).await;
        view.shows("ready").await;
        view.input.send(b"abc").await;
        assert!(!view.input.is_taken());
        while !view.input.is_taken() {
            sleep(Duration::from_millis(5)).await;
        }
    });
}
