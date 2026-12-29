//! The link between a client and a server.
//!
//! `protocol/from-client-1.txt` and `to-client-1.txt` hold every message of version 1 as it is on
//! the wire. A line is the kind of a frame, and its JSON. The rule of `worker.rs` counts here too:
//! never change one after the compatibility promise starts.

use kea_protocol::client::{
    Called, Command, Commands, Earlier, Event, FromClient, FromServer, ImagePiece, Kind, Piece,
    RequestId, Role, StreamId, Tell, encode_answer, encode_input, encode_output, read_result,
};
use kea_protocol::frame::{Frame, split};
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Content, Pane, State};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn lines(file: &str) -> impl Iterator<Item = (u8, &str)> {
    file.lines().map(|line| {
        let (kind, json) = line.split_once(' ').unwrap();
        (kind.parse().unwrap(), json)
    })
}

/// The JSON in a whole frame.
fn json(frame: Vec<u8>) -> String {
    let (frame, len) = split(&frame).unwrap().unwrap();
    assert_eq!(len, frame.content.len() + 5);
    String::from_utf8(frame.content.to_vec()).unwrap()
}

fn answer<T: Serialize + DeserializeOwned>(id: &RequestId, result: &Value) -> Option<String> {
    let result: T = read_result(result.clone()).ok()?;
    Some(json(encode_answer(id, &result).unwrap()))
}

#[test]
fn saved_messages_of_version_1_keep_their_bytes() {
    for (kind, line) in lines(include_str!("protocol/from-client-1.txt")) {
        let content = line.as_bytes();
        let again = match FromClient::decode(Frame { kind, content }).expect(line) {
            FromClient::Hello(hello) => hello.encode(),
            FromClient::Request { id, ask } => ask.encode(&id),
            FromClient::Tell(tell) if tell != Tell::Unknown => tell.encode(),
            other => panic!("{line}: {other:?}"),
        };
        assert_eq!(json(again.unwrap()), line);
    }
    for (kind, line) in lines(include_str!("protocol/to-client-1.txt")) {
        let content = line.as_bytes();
        let again = match FromServer::decode(Frame { kind, content }).expect(line) {
            FromServer::Hello(hello) => json(hello.encode().unwrap()),
            FromServer::Refused(refused) => json(refused.encode().unwrap()),
            FromServer::Event(event) if event != Event::Unknown => json(event.encode().unwrap()),
            FromServer::Answer { id, result } => (answer::<Commands>(&id, &result))
                .or_else(|| answer::<Command>(&id, &result))
                .or_else(|| answer::<Called>(&id, &result))
                .or_else(|| answer::<State>(&id, &result))
                .or_else(|| answer::<Earlier>(&id, &result))
                .or_else(|| answer::<ImagePiece>(&id, &result))
                .expect(line),
            other => panic!("{line}: {other:?}"),
        };
        assert_eq!(again, line);
    }
}

#[test]
fn the_bytes_of_a_stream_have_its_number_in_front() {
    let piece = Piece {
        stream: StreamId(258),
        bytes: b"\x1b[A".to_vec(),
    };
    for (kind, frame) in [
        (6, encode_output(piece.stream, &piece.bytes)),
        (7, encode_input(piece.stream, &piece.bytes)),
    ] {
        let frame = frame.unwrap();
        assert_eq!(
            frame,
            [
                &[0, 0, 0, 12, kind, 0, 0, 0, 0, 0, 0, 1, 2],
                &piece.bytes[..]
            ]
            .concat()
        );
        let (frame, _) = split(&frame).unwrap().unwrap();
        // Each side takes only what the other one may send.
        let (from_client, from_server) = (FromClient::decode(frame), FromServer::decode(frame));
        assert_eq!(
            from_client == Ok(FromClient::Input(piece.clone())),
            kind == 7
        );
        assert_eq!(
            from_server == Ok(FromServer::Output(piece.clone())),
            kind == 6
        );
    }
    let content = &[0; 7];
    assert!(FromClient::decode(Frame { kind: 7, content }).is_err());
}

/// It gets no answer, so nobody would hear why.
#[test]
fn a_notification_that_makes_no_sense_is_skipped() {
    for line in [
        r#"{"jsonrpc":"2.0","method":"stream.resize","params":{"stream":1}}"#,
        r#"{"jsonrpc":"2.0","method":"stream.fly","params":{"stream":1}}"#,
    ] {
        let content = line.as_bytes();
        let read = FromClient::decode(Frame { kind: 2, content });
        assert_eq!(read, Ok(FromClient::Tell(Tell::Unknown)));
    }
}

#[test]
fn a_message_is_refused_by_its_id_if_it_has_one() {
    let number = Some(RequestId::Number(7));
    let long = format!(
        r#"{{"jsonrpc":"2.0","id":"{}","method":"state.get"}}"#,
        "x".repeat(129)
    );
    let cases = [
        // Another method can be done without, so it is not an error here.
        (
            r#"{"jsonrpc":"2.0","id":7,"method":"commands.call","params":{}}"#,
            number.clone(),
            Reason::InvalidParams,
        ),
        (
            r#"{"jsonrpc":"2.0","id":7,"method":"state.get","params":[]}"#,
            number.clone(),
            Reason::InvalidParams,
        ),
        (
            r#"{"jsonrpc":"2.0","id":7,"method":"state.get","params":null}"#,
            number.clone(),
            Reason::InvalidParams,
        ),
        (
            r#"{"id":7,"method":"state.get"}"#,
            number,
            Reason::InvalidRequest,
        ),
        (
            r#"{"jsonrpc":"2.0","id":"a","result":{},"method":4}"#,
            Some(RequestId::Text("a".into())),
            Reason::InvalidRequest,
        ),
        (
            r#"{"jsonrpc":"2.0","id":-1,"method":"state.get"}"#,
            None,
            Reason::InvalidRequest,
        ),
        (
            r#"{"jsonrpc":"2.0","id":7,"result":{}}"#,
            None,
            Reason::InvalidRequest,
        ),
        (
            r#"[{"jsonrpc":"2.0","id":7,"method":"state.get"}]"#,
            None,
            Reason::InvalidRequest,
        ),
        (&long, None, Reason::InvalidRequest),
        ("{", None, Reason::ParseError),
    ];
    for (line, id, reason) in cases {
        let content = line.as_bytes();
        let refused = FromClient::decode(Frame { kind: 2, content }).expect_err(line);
        assert_eq!((refused.id, refused.reason), (id, reason), "{line}");
    }
}

#[test]
fn a_request_without_fields_can_leave_them_out() {
    let content = br#"{"jsonrpc":"2.0","id":"a","method":"events.subscribe"}"#;
    let read = FromClient::decode(Frame { kind: 2, content });
    assert!(matches!(read, Ok(FromClient::Request { .. })), "{read:?}");
}

/// Saved from a newer client. It must get a hello, or it cannot find out who is too old.
#[test]
fn a_hello_with_a_new_role_can_be_read() {
    let content =
        br#"{"versions":{"version":9,"oldest":8},"role":"agent","pane":3,"build":"9.0.0"}"#;
    match FromClient::decode(Frame { kind: 1, content }) {
        Ok(FromClient::Hello(hello)) => assert_eq!(hello.role, Role::Unknown),
        other => panic!("{other:?}"),
    }
}

/// The choices that a newer server can extend without a new version.
#[test]
fn a_new_type_or_content_does_not_break_what_is_around_it() {
    let field = |kind: Value| json!({"name": "a", "about": "", "type": kind, "optional": false});
    let types = [
        json!("rest"),
        json!({"map": ["text", 1]}),
        json!({"choice": 4}),
        json!(null),
    ];
    for new in types {
        let args = [
            field(new.clone()),
            field(json!({"list": new})),
            field(json!("pane")),
        ];
        let command = json!({"name": "a.b", "about": "", "args": args, "result": []});
        let read: Command = read_result(command.clone()).unwrap();
        let unknown = Kind::Unknown(new);
        assert_eq!(read.args[1].kind, Kind::List(Box::new(unknown.clone())));
        assert_eq!(
            (&read.args[0].kind, &read.args[2].kind),
            (&unknown, &Kind::Pane)
        );
        assert_eq!(
            serde_json::to_value(read).unwrap(),
            command,
            "passed on as it came"
        );
    }
    for new in [json!("clock"), json!({"terminal": {"title": "sh"}})] {
        let pane = json!({"id": 3, "folder": "/", "content": new});
        let read: Pane = read_result(pane).unwrap();
        assert_eq!(read.content, Content::Unknown(new));
    }
}
