//! `kea connect`: joins its input and output to the socket of the server. `ssh <host> kea connect` is
//! how another machine reaches the server of this one.
//!
//! It passes bytes on and knows nothing about them. Each direction has a thread of its own, because
//! neither may ever wait for the other: a socket on macOS holds only 8 KiB.

use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;
use std::thread;

use kea_client::{Profile, Start};

use crate::cli::{Failure, STARTS, start_server};

pub const HELP: &str = "\
Joins its input and output to the server of this machine. The Kea of another
machine runs it over SSH. It is not for a person.

Usage: kea connect [--no-start]

Options:
  --no-start        Do not start a server when none runs
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help

Only the bytes of the protocol go to the output (docs/protocol.md), and errors
to the error output. It ends when the server or the other side does.

Exit codes: 0 one side ended it, 1 not done, 2 wrong usage, 3 no server runs, or
none could start.
";

/// Prints no error for a server that does not run and was not wanted: the exit code says it.
pub fn run(profile: &Profile, start: Start) -> ExitCode {
    let (code, why) = match open(profile, start) {
        Ok(Some(server)) => match join(server) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(e) => (1, e.to_string()),
        },
        Ok(None) => return ExitCode::from(3),
        Err(Failure::NoServer(why)) => (3, why),
        Err(
            Failure::Usage(why)
            | Failure::Other(why)
            | Failure::Lost(why)
            | Failure::Refused(_, why)
            | Failure::NoWay(_, why),
        ) => (1, why),
    };
    let _ = writeln!(io::stderr(), "kea connect: {why}");
    ExitCode::from(code)
}

/// `None`: no server runs, and none was started.
fn open(profile: &Profile, start: Start) -> Result<Option<UnixStream>, Failure> {
    let socket = profile.socket().map_err(Failure::Other)?;
    // Somebody can stop also the one that was just started.
    for _ in 0..STARTS {
        if let Some(server) = there(&socket)? {
            return Ok(Some(server));
        }
        if start == Start::Never {
            return Ok(None);
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let runtime = runtime.map_err(|e| Failure::Other(e.to_string()))?;
        runtime.block_on(start_server(profile))?;
    }
    match there(&socket)? {
        Some(server) => Ok(Some(server)),
        None => Err(Failure::NoServer(format!(
            "the server ended each time, and said nothing. It was started {STARTS} times"
        ))),
    }
}

fn there(socket: &Path) -> Result<Option<UnixStream>, Failure> {
    match UnixStream::connect(socket) {
        Ok(server) => Ok(Some(server)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            Ok(None)
        }
        Err(e) => Err(Failure::Other(format!("{}: {e}", socket.display()))),
    }
}

/// Until the server closes. When our input ends, it hears that, and then it closes too.
fn join(server: UnixStream) -> io::Result<()> {
    // Without the buffers of the standard library, which wait for the end of a line.
    let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let to_server = server.try_clone()?;
    // It ends with this process, also in the middle of a read.
    thread::spawn(move || {
        let _ = pass(input, &to_server);
        let _ = to_server.shutdown(Shutdown::Write);
    });
    match pass(&server, output) {
        // Nobody reads any more: that is how the other side ends it.
        Err(e) if matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset) => Ok(()),
        passed => passed,
    }
}

fn pass(mut from: impl Read, mut to: impl Write) -> io::Result<()> {
    let mut bytes = vec![0; 64 << 10];
    loop {
        match from.read(&mut bytes) {
            Ok(0) => return Ok(()),
            Ok(len) => to.write_all(&bytes[..len])?,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}
