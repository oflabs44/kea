//! The link between a client and a server.
//!
//! `protocol/from-client-1.txt` and `to-client-1.txt` hold every message of version 1 as it is on
//! the wire. A line is the kind of a frame, and its JSON. The rule of `worker.rs` counts here too:
//! never change one after the compatibility promise starts.

use kea_protocol::client::{
    Called, Commands, Event, FromClient, FromServer, RequestId, encode_answer, read_result,
};
use kea_protocol::frame::{Frame, split};
use kea_protocol::rpc::Reason;
use kea_protocol::state::State;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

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
            other => panic!("{line}: {other:?}"),
        };
        assert_eq!(json(again.unwrap()), line);
    }
    for (kind, line) in lines(include_str!("protocol/to-client-1.txt")) {
        let content = line.as_bytes();
        let again = match FromServer::decode(Frame { kind, content }).expect(line) {
            FromServer::Hello(hello) => json(hello.encode().unwrap()),
            FromServer::Refused(refused) => json(refused.encode().unwrap()),
            FromServer::Event(event @ Event::Changed(_)) => json(event.encode().unwrap()),
            FromServer::Answer { id, result } => (answer::<Commands>(&id, &result))
                .or_else(|| answer::<Called>(&id, &result))
                .or_else(|| answer::<State>(&id, &result))
                .expect(line),
            other => panic!("{line}: {other:?}"),
        };
        assert_eq!(again, line);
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
