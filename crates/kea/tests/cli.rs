//! Drives the `kea` binary from outside.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, Output};

fn kea(args: &[&OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kea"))
        .args(args)
        .output()
        .expect("kea starts")
}

#[test]
fn an_unknown_argument_is_a_usage_error() {
    let cases: [(&[&OsStr], &str); 3] = [
        (&[OsStr::new("--nope")], "'--nope'"),
        (&[OsStr::new("--version"), OsStr::new("extra")], "'extra'"),
        // A path need not be UTF-8.
        (&[OsStr::from_bytes(b"caf\xe9")], "'caf\u{fffd}'"),
    ];
    for (args, named) in cases {
        let out = kea(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(named), "{args:?}: {stderr}");
        assert!(out.stdout.is_empty(), "{args:?}: errors go to stderr");
    }
}
