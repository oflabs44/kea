//! The frame decoder with input that nobody should send.

use std::io::{self, Read};

use kea_protocol::frame::{FrameError, MAX_FRAME, TooLong, read, split};
use kea_protocol::worker::{Output, Place, ProgramId, Time};

fn frame(kind: u8, content: &[u8]) -> Vec<u8> {
    let len = u32::try_from(content.len() + 1).unwrap();
    [&len.to_be_bytes()[..], &[kind], content].concat()
}

/// Gives one byte at a time, as a slow connection can.
struct Slow<'a>(&'a [u8]);

impl Read for Slow<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let most = buffer.len().min(1);
        self.0.read(&mut buffer[..most])
    }
}

#[test]
fn frames_come_out_whole_however_they_arrive() {
    let bytes = [frame(2, b"{}"), frame(200, b""), frame(3, &[0; 9])].concat();
    let expected = [(2, &b"{}"[..]), (200, b""), (3, &[0; 9])];

    let (mut from, mut buffer) = (Slow(&bytes), Vec::new());
    for (kind, content) in expected {
        let got = read(&mut from, &mut buffer).unwrap().unwrap();
        assert_eq!((got.kind, got.content), (kind, content));
    }
    assert!(read(&mut from, &mut buffer).unwrap().is_none());

    let mut rest = &bytes[..];
    for (kind, content) in expected {
        let whole = 5 + content.len();
        for cut in 0..whole {
            assert!(split(&rest[..cut]).unwrap().is_none(), "{cut} bytes");
        }
        let (got, taken) = split(rest).unwrap().unwrap();
        assert_eq!((got.kind, got.content, taken), (kind, content, whole));
        rest = &rest[taken..];
    }
    assert!(rest.is_empty());
}

#[test]
fn a_length_that_no_frame_has_ends_the_stream() {
    let long = u32::try_from(MAX_FRAME + 1).unwrap();
    // The last one is the start of a line of text.
    for head in [0_u32.to_be_bytes(), long.to_be_bytes(), [0xff; 4], *b"HTTP"] {
        let mut buffer = Vec::new();
        let from_reader = read(&mut &head[..], &mut buffer).unwrap_err();
        let from_slice = split(&head).unwrap_err();
        for error in [from_reader, from_slice] {
            match (u32::from_be_bytes(head), error) {
                (0, FrameError::Empty) => {}
                (len, FrameError::TooLong(got)) => assert_eq!(got, len as usize),
                (len, error) => panic!("{len}: {error:?}"),
            }
        }
    }
}

#[test]
fn a_cut_frame_is_an_error_and_takes_no_memory_for_what_did_not_come() {
    let len = u32::try_from(MAX_FRAME).unwrap().to_be_bytes();
    let bytes = [&len[..], &[3], b"only this"].concat();
    for cut in 1..=bytes.len() {
        let mut buffer = Vec::new();
        let error = read(&mut &bytes[..cut], &mut buffer).unwrap_err();
        assert!(matches!(error, FrameError::Cut), "{cut} bytes: {error:?}");
        assert!(buffer.capacity() < 64 << 10, "{}", buffer.capacity());
    }
}

#[test]
fn the_largest_frame_goes_through_and_a_larger_one_is_not_sent() {
    // A kind, a program, a place, and a time come before the bytes.
    let most = vec![b'x'; MAX_FRAME - 25];
    let output = |bytes| {
        let (program, at, time) = (ProgramId(1), Place(0), Time(0));
        Output {
            program,
            at,
            time,
            bytes,
        }
        .encode()
    };
    let bytes = output(&most).unwrap();
    assert_eq!(split(&bytes).unwrap().unwrap().1, bytes.len());
    let more = [&most[..], b"x"].concat();
    assert_eq!(output(&more), Err(TooLong { len: MAX_FRAME + 1 }));
}
