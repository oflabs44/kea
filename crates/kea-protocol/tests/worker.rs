//! The link between a server and a worker.
//!
//! `protocol/from-server-1.txt` and `from-worker-1.txt` hold every message of version 1 as it is on
//! the wire. A later version must still read them, so never change one after the compatibility
//! promise starts (`docs/protocol.md`). A line is the kind of a frame, and its content: JSON, or
//! `hex` and bytes.

use kea_protocol::frame::{Frame, Malformed, TooLong, split};
use kea_protocol::hello::{Agreement, Hello, Role, Versions};
use kea_protocol::worker::{Ask, FromServer, FromWorker, Reason, Request, Tell};

fn saved(file: &str) -> impl Iterator<Item = (&str, Vec<u8>)> {
    file.lines().map(|line| {
        let (kind, content) = line.split_once(' ').unwrap();
        let content = match content.strip_prefix("hex ") {
            None => content.as_bytes().to_vec(),
            Some(hex) => (hex.as_bytes().chunks(2))
                .map(|two| u8::from_str_radix(str::from_utf8(two).unwrap(), 16).unwrap())
                .collect(),
        };
        let len = u32::try_from(content.len() + 1).unwrap();
        let kind = kind.parse().unwrap();
        let frame = [&len.to_be_bytes()[..], &[kind], &content].concat();
        (line, frame)
    })
}

fn whole(bytes: &[u8]) -> Frame<'_> {
    split(bytes).unwrap().unwrap().0
}

fn server_again(message: &FromServer) -> Result<Vec<u8>, TooLong> {
    match message {
        FromServer::Hello(hello) => hello.encode(),
        FromServer::Request(request) => request.encode(),
        FromServer::Input(input) => input.encode(),
        FromServer::State(state) => state.encode(),
        FromServer::Unknown { kind } => panic!("kind {kind}"),
    }
}

fn worker_again(message: &FromWorker) -> Result<Vec<u8>, TooLong> {
    match message {
        FromWorker::Hello(hello) => hello.encode(),
        FromWorker::Tell(tell) => tell.encode(),
        FromWorker::Output(output) => output.encode(),
        FromWorker::State(state) => state.encode(),
        FromWorker::Unknown { kind } => panic!("kind {kind}"),
    }
}

#[test]
fn saved_messages_of_version_1_keep_their_bytes() {
    for (line, bytes) in saved(include_str!("protocol/from-server-1.txt")) {
        let message = FromServer::decode(whole(&bytes)).expect(line);
        assert_eq!(server_again(&message).unwrap(), bytes, "{line}");
    }
    for (line, bytes) in saved(include_str!("protocol/from-worker-1.txt")) {
        let message = FromWorker::decode(whole(&bytes)).expect(line);
        assert_eq!(worker_again(&message).unwrap(), bytes, "{line}");
    }
}

/// Puts a new field into every object of the JSON. `{"ended":..}` and its like are a name with one
/// value, not an object with fields.
fn with_new_fields(line: &str) -> String {
    let named = ["terminal", "ended", "code", "signal"].map(|name| format!("\"{name}\":"));
    let mut parts = line.split('{');
    let mut out = parts.next().unwrap().to_owned();
    for part in parts {
        let fields = !named.iter().any(|name| part.starts_with(name));
        out += if fields { r#"{"new":{"a":[1]},"# } else { "{" };
        out += part;
    }
    out
}

#[test]
fn a_field_that_is_not_known_is_skipped() {
    fn both(file: &str, check: impl Fn(&str, Frame, Frame)) {
        for line in file.lines().filter(|line| !line.contains(" hex ")) {
            let new = with_new_fields(line);
            let [new, old] = [&new, line].map(|line| saved(line).next().unwrap().1);
            assert_ne!(new, old);
            check(line, whole(&new), whole(&old));
        }
    }
    both(
        include_str!("protocol/from-server-1.txt"),
        |line, new, old| {
            assert_eq!(FromServer::decode(new), FromServer::decode(old), "{line}");
        },
    );
    both(
        include_str!("protocol/from-worker-1.txt"),
        |line, new, old| {
            assert_eq!(FromWorker::decode(new), FromWorker::decode(old), "{line}");
        },
    );
}

fn from_server(kind: u8, content: &[u8]) -> Result<FromServer<'_>, Malformed> {
    FromServer::decode(Frame { kind, content })
}

fn from_worker(kind: u8, content: &[u8]) -> Result<FromWorker<'_>, Malformed> {
    FromWorker::decode(Frame { kind, content })
}

#[test]
fn a_message_that_is_not_known_can_be_refused_by_its_number() {
    let ask = br#"{"request":9,"ask":"paint","program":7,"colour":{"r":1}}"#;
    let expected = Request {
        request: 9,
        ask: Ask::Unknown,
    };
    assert_eq!(from_server(2, ask), Ok(FromServer::Request(expected)));

    let tell = from_worker(2, br#"{"tell":"painted","program":7}"#);
    assert_eq!(tell, Ok(FromWorker::Tell(Tell::Unknown)));

    let refused = br#"{"tell":"refused","request":9,"reason":"too_late","why":"it is late"}"#;
    let expected = Tell::Refused {
        request: Some(9),
        reason: Reason::Unknown,
        why: "it is late".into(),
    };
    assert_eq!(from_worker(2, refused), Ok(FromWorker::Tell(expected)));

    // A kind of frame, also one that only the other side may send.
    assert_eq!(from_server(77, b"?"), Ok(FromServer::Unknown { kind: 77 }));
    assert_eq!(from_server(3, b"?"), Ok(FromServer::Unknown { kind: 3 }));
    assert_eq!(from_worker(4, b"?"), Ok(FromWorker::Unknown { kind: 4 }));
}

#[test]
fn a_message_that_makes_no_sense_is_refused_by_its_number_if_it_has_one() {
    let no_columns = [&[0; 16][..], &[0, 0, 0, 24, 0, 8, 0, 16]].concat();
    let cases: [(u8, &[u8], Option<u64>); 8] = [
        (2, br#"{"request":9,"ask":"forget"}"#, Some(9)),
        (2, br#"{"request":9,"ask":"forget","program":-1}"#, Some(9)),
        (
            2,
            br#"{"request":9,"ask":"resize","program":7,"size":{"cols":0,"rows":24,"cell_width":8,"cell_height":16}}"#,
            Some(9),
        ),
        (2, br#"{"ask":"forget","program":7}"#, None),
        (2, b"\xff\x00garbage", None),
        (2, b"", None),
        (4, &[0; 15], None),
        (5, &no_columns, None),
    ];
    for (kind, content, request) in cases {
        let shown = String::from_utf8_lossy(content);
        let malformed = from_server(kind, content).expect_err(&shown);
        assert_eq!(malformed.request, request, "{shown}");
    }
}

#[test]
fn no_value_of_an_environment_is_ever_printed() {
    let start = |env: &str| {
        format!(
            r#"{{"request":1,"ask":"start_plain","program":7,"command":"a","args":[],"folder":"/","env":{env}}}"#
        )
    };
    let good = start(r#"[["TOKEN","hunter2"]]"#);
    let printed = format!("{:?}", from_server(2, good.as_bytes()).unwrap());
    assert!(printed.contains("TOKEN"), "{printed}");
    assert!(!printed.contains("hunter2"), "{printed}");

    // A client that sends it in another form, and one that puts it in the wrong field.
    let program = good.replace(r#""program":7"#, r#""program":"hunter2""#);
    let cut = &good[..good.len() - 4];
    for bad in [
        &start(r#""hunter2""#),
        &start(r#"{"TOKEN":"hunter2"}"#),
        &program,
        cut,
    ] {
        let malformed = from_server(2, bad.as_bytes()).expect_err(bad);
        let printed = format!("{malformed} {malformed:?}");
        assert!(!printed.contains("hunter2"), "{printed}");
    }

    // What a person types.
    let input = [&[0; 16][..], b"hunter2"].concat();
    let printed = format!("{:?}", from_server(4, &input).unwrap());
    let bytes = format!("{:?}", b"hunter2");
    assert!(
        !printed.contains("hunter2") && !printed.contains(&bytes),
        "{printed}"
    );
}

#[test]
fn two_versions_find_out_who_must_be_updated() {
    use Agreement::{Agreed, TooNew, TooOld};
    let cases = [
        ((1, 1), (1, 1), Agreed { version: 1 }, Agreed { version: 1 }),
        ((3, 1), (2, 2), Agreed { version: 2 }, Agreed { version: 2 }),
        ((3, 2), (2, 1), Agreed { version: 2 }, Agreed { version: 2 }),
        ((3, 2), (1, 1), TooOld, TooNew),
    ];
    for (a, b, for_a, for_b) in cases {
        let [a, b] = [a, b].map(|(version, oldest)| Versions::new(version, oldest));
        assert_eq!((a.agree(b), b.agree(a)), (for_a, for_b), "{a:?} {b:?}");
    }
}

#[test]
fn a_hello_is_checked() {
    let hello = |versions: &str, role: &str, machine: &str| {
        let json = format!(
            r#"{{"versions":{versions},"role":"{role}","machine":"{machine}","build":"9"}}"#
        );
        match from_worker(1, json.as_bytes()) {
            Ok(FromWorker::Hello(hello)) => Some(hello),
            Ok(other) => panic!("{other:?}"),
            Err(_) => None,
        }
    };
    let (new, machine) = (r#"{"version":9,"oldest":7}"#, "0123456789abcdef".repeat(2));
    // A far newer side can still be read, to say what does not fit.
    let Some(Hello { role, versions, .. }) = hello(new, "gateway", &machine) else {
        panic!("a newer hello is not read");
    };
    assert_eq!(role, Role::Unknown);
    assert_eq!(Versions::new(1, 1).agree(versions), Agreement::TooNew);

    assert_eq!(
        hello(r#"{"version":1,"oldest":2}"#, "worker", &machine),
        None
    );
    assert_eq!(hello(new, "worker", "pc"), None);
    assert_eq!(hello(new, "worker", &machine.to_uppercase()), None);
}
