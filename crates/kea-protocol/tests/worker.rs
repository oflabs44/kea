//! The link between a server and a worker.
//!
//! `protocol/from-server-1.txt` and `from-worker-1.txt` hold every message of version 1 as it is on
//! the wire. A later version must still read them, so never change one after the compatibility
//! promise starts (`docs/protocol.md`). A line is the kind of a frame, and its content: JSON, or
//! `hex` and bytes.

use kea_protocol::frame::{Frame, MAX_JSON, Malformed, TooLong, split};
use kea_protocol::handover::Handed;
use kea_protocol::hello::{Agreement, Hello, Role, Versions};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::worker::{
    Answer, Ask, Done, FromServer, FromWorker, Listed, Processes, ProgramId, Request, Started,
    Tell, Told,
};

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
        FromServer::Told(told) => told.encode(),
        FromServer::Input(input) => input.encode(),
        FromServer::State(state) => state.encode(),
        other => panic!("{other:?}"),
    }
}

fn worker_again(message: &FromWorker) -> Result<Vec<u8>, TooLong> {
    match message {
        FromWorker::Hello(hello) => hello.encode(),
        FromWorker::Answer(answer) => {
            // Without the request, only the fields say what it is. Everything can be read as `Done`.
            let answer = || answer.clone();
            if let Ok(processes) = answer().read::<Processes>() {
                processes.encode()
            } else if let Ok(started) = answer().read::<Started>() {
                started.encode()
            } else {
                answer().read::<Done>().unwrap().encode()
            }
        }
        FromWorker::Refused(refused) => refused.encode(),
        FromWorker::Tell(tell) => tell.encode(),
        FromWorker::Output(output) => output.encode(),
        FromWorker::State(state) => state.encode(),
        FromWorker::Unknown { kind } => panic!("kind {kind}"),
    }
}

fn handed_again(message: &Handed) -> Result<Vec<u8>, TooLong> {
    match message {
        Handed::Tell(tell) => tell.encode(),
        Handed::State(state) => state.encode(),
        Handed::Output(output) => output.encode(),
        Handed::Input(input) => input.encode(),
        Handed::Unknown => panic!("not known"),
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
    for (line, bytes) in saved(include_str!("protocol/hand-over-1.txt")) {
        let message = Handed::decode(whole(&bytes)).expect(line);
        assert_eq!(handed_again(&message).unwrap(), bytes, "{line}");
    }
}

/// Puts a new field into every object of the JSON. `{"ended":..}` and its like are a name with one
/// value, not an object with fields.
fn with_new_fields(line: &str) -> String {
    let named =
        ["terminal", "ended", "code", "signal", "adopted"].map(|name| format!("\"{name}\":"));
    let mut parts = line.split('{');
    let mut out = parts.next().unwrap().to_owned();
    for part in parts {
        let fields = !named.iter().any(|name| part.starts_with(name));
        out += if fields { r#"{"new":{"a":[1]},"# } else { "{" };
        out += part;
    }
    out.replace(",}", "}")
}

#[test]
fn a_field_that_is_not_known_is_skipped() {
    fn both(file: &str, again: impl Fn(Frame) -> Vec<u8>) {
        for line in file.lines().filter(|line| !line.contains(" hex ")) {
            let new = with_new_fields(line);
            let [new, old] = [&new, line].map(|line| saved(line).next().unwrap().1);
            assert_ne!(new, old);
            assert_eq!(again(whole(&new)), old, "{line}");
        }
    }
    both(include_str!("protocol/from-server-1.txt"), |frame| {
        server_again(&FromServer::decode(frame).unwrap()).unwrap()
    });
    both(include_str!("protocol/from-worker-1.txt"), |frame| {
        worker_again(&FromWorker::decode(frame).unwrap()).unwrap()
    });
    both(include_str!("protocol/hand-over-1.txt"), |frame| {
        handed_again(&Handed::decode(frame).unwrap()).unwrap()
    });
}

fn from_server(kind: u8, content: &[u8]) -> Result<FromServer<'_>, Malformed> {
    FromServer::decode(Frame { kind, content })
}

fn from_worker(kind: u8, content: &[u8]) -> Result<FromWorker<'_>, Malformed> {
    FromWorker::decode(Frame { kind, content })
}

#[test]
fn a_message_that_is_not_known_can_be_refused_by_its_number() {
    // Whatever its `params` are, and also without them.
    for params in [r#","params":{"program":7}"#, r#","params":[7]"#, ""] {
        let ask = format!(r#"{{"jsonrpc":"2.0","id":9,"method":"paint"{params}}}"#);
        let expected = Request {
            id: 9,
            ask: Ask::Unknown,
        };
        let got = from_server(2, ask.as_bytes());
        assert_eq!(got, Ok(FromServer::Request(expected)), "{ask}");
    }
    let tell = br#"{"jsonrpc":"2.0","method":"painted","params":{"program":7}}"#;
    assert_eq!(from_worker(2, tell), Ok(FromWorker::Tell(Tell::Unknown)));

    // A kind of frame, also one that only the other side may send.
    assert_eq!(from_server(77, b"?"), Ok(FromServer::Unknown { kind: 77 }));
    assert_eq!(from_server(3, b"?"), Ok(FromServer::Unknown { kind: 3 }));
    assert_eq!(from_worker(4, b"?"), Ok(FromWorker::Unknown { kind: 4 }));
}

#[test]
fn an_error_is_known_by_its_code() {
    let refused = |error: &str| {
        let json = format!(r#"{{"jsonrpc":"2.0","id":9,"error":{error}}}"#);
        match from_worker(2, json.as_bytes()) {
            Ok(FromWorker::Refused(refused)) => Some(refused.reason),
            Ok(other) => panic!("{other:?}"),
            Err(malformed) => {
                assert_eq!(malformed.id, Some(9), "{error}");
                None
            }
        }
    };
    // The standard lets a side leave out `data`.
    assert_eq!(
        refused(r#"{"code":-32601,"message":"no"}"#),
        Some(Reason::UnknownMessage)
    );
    let new = r#"{"code":9000000000,"message":"no","data":{"reason":"too_late"}}"#;
    assert_eq!(refused(new), Some(Reason::Unknown));
    let new = r#"{"code":9,"message":"no","data":{"reason":"command","cause":"too_new"}}"#;
    assert_eq!(refused(new), Some(Reason::Command));
    assert_eq!(refused(r#"{"code":"ended","message":"no"}"#), None);
    assert_eq!(refused(r#"{"code":5}"#), None);
}

/// What a worker writes back for a frame that it cannot read.
fn refusal(kind: u8, content: &[u8]) -> (Option<u64>, Reason) {
    let shown = String::from_utf8_lossy(content);
    let malformed = from_server(kind, content).expect_err(&shown);
    let bytes = Refused::from(malformed).encode().unwrap();
    match FromWorker::decode(whole(&bytes)) {
        Ok(FromWorker::Refused(refused)) => (refused.id, refused.reason),
        other => panic!("{shown}: {other:?}"),
    }
}

#[test]
fn a_message_that_makes_no_sense_is_refused_by_its_number_if_it_has_one() {
    use Reason::{InvalidParams, InvalidRequest, ParseError};
    let forget = r#""method":"forget","params":{"program":7}"#;
    let cases = [
        // The method is known, and its fields are wrong.
        (r#""id":9,"method":"forget""#, Some(9), InvalidParams),
        (
            r#""id":9,"method":"forget","params":{}"#,
            Some(9),
            InvalidParams,
        ),
        (
            r#""id":9,"method":"forget","params":{"program":-1}"#,
            Some(9),
            InvalidParams,
        ),
        (
            r#""id":9,"method":"resize","params":{"program":7,"size":{"cols":0,"rows":24,"cell_width":8,"cell_height":16}}"#,
            Some(9),
            InvalidParams,
        ),
        // Fields by position.
        (
            r#""id":9,"method":"forget","params":[7]"#,
            Some(9),
            InvalidParams,
        ),
        // No method.
        (r#""id":9"#, Some(9), InvalidRequest),
        (r#""id":9,"method":1"#, Some(9), InvalidRequest),
        (r#""method":1,"params":"bar""#, None, InvalidRequest),
        // Each other type of `id`.
        (&format!(r#""id":"9",{forget}"#), None, InvalidRequest),
        (&format!(r#""id":null,{forget}"#), None, InvalidRequest),
        (&format!(r#""id":9.5,{forget}"#), None, InvalidRequest),
        (&format!(r#""id":-9,{forget}"#), None, InvalidRequest),
        (&format!(r#""id":[9],{forget}"#), None, InvalidRequest),
        // An answer, which only a worker sends. Its number is not one of the server's.
        (r#""id":9,"result":{}"#, None, InvalidRequest),
        (
            r#""id":9,"error":{"code":5,"message":""}"#,
            None,
            InvalidRequest,
        ),
    ];
    for (members, id, reason) in cases {
        let json = format!(r#"{{"jsonrpc":"2.0",{members}}}"#);
        assert_eq!(refusal(2, json.as_bytes()), (id, reason), "{json}");
    }

    // JSON-RPC 1.0, or none.
    let good = format!(r#"{{"jsonrpc":"2.0","id":9,{forget}}}"#);
    assert!(from_server(2, good.as_bytes()).is_ok());
    for version in ["", r#""jsonrpc":"1.0","#, r#""jsonrpc":2.0,"#] {
        let json = good.replace(r#""jsonrpc":"2.0","#, version);
        let expected = (Some(9), InvalidRequest);
        assert_eq!(refusal(2, json.as_bytes()), expected, "{json}");
    }
    // A batch gets one answer, and nothing in it is done.
    for batch in ["[]".into(), format!("[{good}]"), format!("[{good},{good}]")] {
        assert_eq!(refusal(2, batch.as_bytes()), (None, InvalidRequest));
    }
    for garbage in [&b"\xff\x00garbage"[..], b"", &good.as_bytes()[..40]] {
        assert_eq!(refusal(2, garbage), (None, ParseError));
    }
    // Frames that are not JSON.
    let no_columns = [&[0; 16][..], &[0, 0, 0, 24, 0, 8, 0, 16]].concat();
    assert_eq!(refusal(4, &[0; 15]), (None, InvalidRequest));
    assert_eq!(refusal(5, &no_columns), (None, InvalidRequest));
}

#[test]
fn a_notification_never_gets_an_answer() {
    // Also when the same message with a number would be refused, or done.
    for rest in [
        r#""method":"forget","params":{"program":7}"#,
        r#""method":"forget","params":{"program":-1}"#,
        r#""method":"taken","params":{"program":7}"#,
        r#""method":"paint","params":"red""#,
        r#""method":"paint""#,
    ] {
        let json = format!(r#"{{"jsonrpc":"2.0",{rest}}}"#);
        let got = from_server(2, json.as_bytes());
        assert_eq!(got, Ok(FromServer::Told(Told::Unknown)), "{json}");
    }
}

#[test]
fn an_answer_that_makes_no_sense_still_has_its_number() {
    let error = r#""error":{"code":5,"message":"no"}"#;
    let cases = [
        (format!(r#""id":9,"result":{{}},{error}"#), Some(9)),
        (r#""id":9"#.into(), Some(9)),
        (r#""result":{}"#.into(), None),
        (r#""id":null,"result":{}"#.into(), None),
        (r#""id":"9","result":{}"#.into(), None),
        (format!(r#""id":"9",{error}"#), None),
        (error.into(), None),
        // A worker asks nothing.
        (r#""id":9,"method":"paint","params":{}"#.into(), None),
    ];
    for (members, id) in cases {
        let json = format!(r#"{{"jsonrpc":"2.0",{members}}}"#);
        let malformed = from_worker(2, json.as_bytes()).expect_err(&json);
        assert_eq!(malformed.id, id, "{json}");
    }

    // The envelope is right, and the result is not one for this request.
    let done = Answer {
        id: 9,
        result: Done {},
    };
    let bytes = done.encode().unwrap();
    let Ok(FromWorker::Answer(answer)) = FromWorker::decode(whole(&bytes)) else {
        panic!("the answer is not read");
    };
    assert_eq!(answer.clone().read::<Done>(), Ok(done));
    assert_eq!(answer.read::<Started>().unwrap_err().id, Some(9));
}

#[test]
fn a_program_that_cannot_be_read_does_not_hide_the_others() {
    let program = |id: &str, kind: &str, state: &str| {
        format!(
            r#"{{"program":{id},"pid":1,"command":"a","folder":"/","kind":{kind},"state":{state},"end":0}}"#
        )
    };
    let entries = [
        program("7", r#""plain""#, r#""running""#),
        program("8", r#"{"picture":{"dpi":96}}"#, r#""running""#),
        program("9", r#""plain""#, r#"{"asleep":{"since":4}}"#),
        program(r#""ten""#, r#""plain""#, r#""running""#),
        "null".into(),
        program("12", r#""plain""#, r#""running""#),
    ];
    let list = entries.join(",");
    let json = format!(
        r#"{{"jsonrpc":"2.0","method":"programs","params":{{"project":"shop","programs":[{list}]}}}}"#
    );
    let Ok(FromWorker::Tell(Tell::Programs { programs, .. })) = from_worker(2, json.as_bytes())
    else {
        panic!("the list is not read");
    };
    let got = programs.iter().map(|listed| match listed {
        Listed::Program(program) => Ok(program.program.0),
        Listed::Unreadable { program } => Err(program.map(|ProgramId(id)| id)),
    });
    let expected = [
        Ok(7),
        Err(Some(8)),
        Err(Some(9)),
        Err(None),
        Err(None),
        Ok(12),
    ];
    assert_eq!(got.collect::<Vec<_>>(), expected);
}

#[test]
fn a_start_that_the_system_cannot_pass_is_refused() {
    let start = |command: &str, args: &str, folder: &str, env: &str| {
        let json = format!(
            r#"{{"jsonrpc":"2.0","id":9,"method":"start_plain","params":{{"program":7,"command":{command},"args":{args},"folder":{folder},"env":{env}}}}}"#
        );
        from_server(2, json.as_bytes()).map(|_| ())
    };
    let (a, zero) = (r#""a""#, r#""a\u0000b""#);
    // A value may be empty, and may have `=` in it.
    assert_eq!(start(a, "[]", a, r#"[["A",""],["B","c=d"]]"#), Ok(()));
    let bad = [
        start(a, "[]", a, r#"[["","x"]]"#),
        start(a, "[]", a, r#"[["A","x"],["TOKEN=hunter2",""]]"#),
        start(a, "[]", a, r#"[[[65,61],"x"]]"#),
        start(a, "[]", a, &format!(r#"[[{zero},"x"]]"#)),
        start(a, "[]", a, &format!(r#"[["A",{zero}]]"#)),
        start(a, "[]", a, r#"[["A",[255,0]]]"#),
        start(a, &format!("[{zero}]"), a, "[]"),
        start(zero, "[]", a, "[]"),
        start(a, "[]", zero, "[]"),
    ];
    for (n, start) in bad.into_iter().enumerate() {
        assert_eq!(start.expect_err(&n.to_string()).id, Some(9), "{n}");
    }
}

#[test]
fn a_message_has_a_lower_limit_than_a_state() {
    let refused = |why: usize| Refused::<u64> {
        id: None,
        reason: Reason::System,
        cause: None,
        why: "x".repeat(why),
    };
    let around = refused(0).encode().unwrap().len() - 5;
    let largest = refused(MAX_JSON - around).encode().unwrap();
    assert!(FromWorker::decode(whole(&largest)).is_ok());
    let more = refused(MAX_JSON - around + 1).encode();
    assert_eq!(more, Err(TooLong { len: MAX_JSON + 2 }));

    let more = [whole(&largest).content, b" "].concat();
    assert!(from_worker(2, &more).is_err());
    assert!(from_worker(5, &more).is_ok());
}

#[test]
fn no_argument_and_nothing_of_an_environment_is_ever_printed() {
    let start = |env: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"start_plain","params":{{"program":7,"command":"a","args":["--key=hunter2"],"folder":"/","env":{env}}}}}"#
        )
    };
    let good = start(r#"[["TOKEN","hunter2"]]"#);
    let printed = format!("{:?}", from_server(2, good.as_bytes()).unwrap());
    for secret in ["TOKEN", "hunter2", "key"] {
        assert!(!printed.contains(secret), "{printed}");
    }

    // A client that sends it in another form, or as a name, or in the wrong field.
    let program = good.replace(r#""program":7"#, r#""program":"hunter2""#);
    let cut = &good[..good.len() - 4];
    let (id, method) = (
        good.replace(r#""id":1"#, r#""id":"hunter2""#),
        good.replace("start_plain", "hunter2"),
    );
    let printed = format!("{:?}", from_server(2, method.as_bytes()).unwrap());
    assert!(!printed.contains("hunter2"), "{printed}");
    for bad in [
        &start(r#""hunter2""#),
        &start(r#"{"TOKEN":"hunter2"}"#),
        &start(r#"[["TOKEN=hunter2",""]]"#),
        &program,
        &id,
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
        hello(r#"{"version":1,"oldest":2}"#, "server", &machine),
        None
    );
    assert_eq!(hello(new, "server", "pc"), None);
    assert_eq!(hello(new, "server", &machine.to_uppercase()), None);
    // A worker without its `pid`.
    assert_eq!(hello(new, "worker", &machine), None);
}
