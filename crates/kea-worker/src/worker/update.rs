//! A running worker becomes another binary and keeps its programs. `docs/protocol.md` ("The
//! hand-over") has the rules. The old binary does most of it, so a mistake here stays in each
//! worker that runs it.
//!
//! The new binary gets everything through a connection that only it has, twice:
//!
//! 1. **Rehearsal:** in a child, which the worker ends when it has said that it could go on.
//! 2. **Take-over:** in this process, by `exec`, so that the programs keep their parent. A copy of
//!    this process gives it everything, and goes on as the worker if the new binary fails.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kea_protocol::frame::{self, TooLong};
use kea_protocol::handover::{self, Handed, Tell, Tie, VERSIONS};
use kea_protocol::hello::Agreement;
use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use kea_protocol::worker::{Input, Output, Place, ProgramId, State};

use super::{Life, Worker, read};
use crate::connection::{PATIENCE, Server};
use crate::log::Saved;
use crate::program::{No, Piece, Program, no};
use crate::sys::{self, Fork, OpenFiles, Waiter};

// ---- The old binary ----

/// So long may the rehearsal take, and again the take-over, also when the new binary makes
/// progress all the time: the programs stand still, and nobody can stop it.
const LONGEST: Duration = Duration::from_secs(60);

/// For tests: a shorter [`LONGEST`], in seconds. It can never make it longer.
const SHORTER: &str = "KEA_UPDATE_LIMIT";

/// How an update failed after the rehearsal.
enum Failed {
    /// The system did not run the binary. Nothing changed.
    NotRun(io::Error),
    /// This is the copy now.
    WayBack(io::Error),
}

impl Worker {
    /// Comes back only when it did not work.
    pub(super) fn turn_into(&mut self, server: &mut Server, binary: Text) -> No {
        let binary = PathBuf::from(OsString::from(binary));
        if !binary.is_absolute() {
            return no(
                Reason::InvalidParams,
                "the path of the binary is not absolute",
            );
        }
        for (id, program) in &mut self.programs {
            // An end that is here already is told by this binary, which can still see how.
            program.look_for_exit();
            while program.is_draining() {
                read(*id, program, Some(server), &mut self.buffer);
            }
            // From now on nobody reads it, until this is over.
            program.hold();
        }
        let mut ties = Vec::new();
        for (id, program) in &self.programs {
            match program.tie_of_copy() {
                Ok(tie) => ties.push(tie),
                Err(e) => {
                    let why = format!("there is no way back for program {}: {e}", id.0);
                    return no(Reason::Rehearsal, why);
                }
            }
        }
        if let Err(e) = self.rehearse(&binary) {
            return no(Reason::Rehearsal, format!("the rehearsal failed: {e}"));
        }
        match self.exchange(&binary) {
            Failed::NotRun(e) => no(Reason::Rehearsal, format!("the binary does not run: {e}")),
            Failed::WayBack(e) => {
                self.go_on_as_copy(ties);
                no(Reason::WayBack, format!("the take-over failed: {e}"))
            }
        }
    }

    /// The new binary gets everything in a child, and must say that it could go on.
    fn rehearse(&self, binary: &Path) -> io::Result<()> {
        let (ours, theirs) = UnixStream::pair()?;
        match sys::fork()? {
            Fork::Child => {
                sys::lead_group(std::process::id());
                self.run(binary, &theirs);
                sys::leave()
            }
            Fork::Parent { child } => {
                // Both do it, because nobody knows which one is first.
                sys::lead_group(child);
                drop(theirs);
                let done = self.offer(&ours);
                // What it started has the lock and the terminals open too.
                sys::end_group(child);
                done
            }
        }
    }

    fn exchange(&self, binary: &Path) -> Failed {
        let worker = std::process::id();
        match UnixStream::pair().and_then(|pair| Ok((pair, sys::fork()?))) {
            Err(e) => Failed::NotRun(e),
            Ok(((_ours, theirs), Fork::Parent { child: copy })) => {
                let e = self.run(binary, &theirs);
                // While `theirs` is open, so that the copy does not take this for a crash.
                sys::end_child(copy);
                Failed::NotRun(e)
            }
            Ok(((ours, theirs), Fork::Child)) => {
                drop(theirs);
                let copy = std::process::id();
                let done =
                    (self.offer(&ours)).and_then(|()| say(&ours, Tell::Go { copy }.encode()));
                match done {
                    Ok(()) => sys::leave(),
                    Err(e) => {
                        // Two workers must never read the same terminals.
                        sys::end_parent(worker);
                        Failed::WayBack(e)
                    }
                }
            }
        }
    }

    /// Runs the new binary in this process. Comes back only when the system cannot do that.
    fn run(&self, binary: &Path, from: &UnixStream) -> io::Error {
        let mut kept = vec![
            from.as_raw_fd(),
            self.listener.as_raw_fd(),
            self.lock.as_raw_fd(),
        ];
        kept.extend(self.programs.values().flat_map(Program::descriptors));
        kept.iter().for_each(|fd| sys::keep_on_exec(*fd, true));
        let from = from.as_raw_fd().to_string();
        let e = sys::exec(binary, &["worker", "--hand-over", &from]);
        kept.iter().for_each(|fd| sys::keep_on_exec(*fd, false));
        e
    }

    /// Gives a new binary everything, and checks that it has it. It fails when the new one ends,
    /// or is too slow for [`Limited`].
    fn offer(&self, to: &UnixStream) -> io::Result<()> {
        let to = &Limited::new(to);
        let about = handover::Worker {
            versions: VERSIONS,
            state: self.state.clone().into_os_string().into(),
            project: self.project.clone(),
            machine: self.machine.clone(),
            listener: self.listener.as_raw_fd(),
            lock: self.lock.as_raw_fd(),
            files: self.files.numbers(),
        };
        say(to, Tell::Worker(about).encode())?;
        for (id, program) in &self.programs {
            program.hand_over(*id, &mut |frame| say(to, frame))?;
        }
        say(to, Tell::Whole {}.encode())?;

        let mut buffer = Vec::new();
        loop {
            return match next(to, &mut buffer)? {
                None => Err(io::Error::other("the new binary ended")),
                // From a later one, such as how far it is.
                Some(Handed::Unknown | Handed::Tell(Tell::Unknown)) => continue,
                Some(Handed::Tell(Tell::Ready { programs })) if programs == self.ends() => Ok(()),
                Some(_) => Err(io::Error::other("the new binary does not have everything")),
            };
        }
    }

    fn ends(&self) -> Vec<(ProgramId, Place)> {
        (self.programs.iter())
            .map(|(id, program)| (*id, program.log().end()))
            .collect()
    }

    fn go_on_as_copy(&mut self, ties: Vec<Tie>) {
        for (program, tie) in self.programs.values_mut().zip(ties) {
            program.untie(tie);
        }
        self.life = Life::without_server(!self.programs.is_empty());
    }
}

/// The connection to a new binary. It fails after [`PATIENCE`] without progress, and in any case
/// after [`LONGEST`].
struct Limited<'a> {
    to: &'a UnixStream,
    until: Instant,
}

impl Limited<'_> {
    fn new(to: &UnixStream) -> Limited<'_> {
        let shorter = std::env::var(SHORTER).ok().and_then(|s| s.parse().ok());
        let limit = shorter.map_or(LONGEST, |s| LONGEST.min(Duration::from_secs(s)));
        let until = Instant::now() + limit;
        Limited { to, until }
    }

    /// How long the next step may wait.
    fn left(&self) -> io::Result<Option<Duration>> {
        match self.until.saturating_duration_since(Instant::now()) {
            Duration::ZERO => Err(io::Error::other("the new binary takes too long")),
            left => Ok(Some(left.min(PATIENCE))),
        }
    }

    fn waited(&self) -> io::Error {
        let stuck = || io::Error::other("the new binary takes nothing and says nothing");
        self.left().err().unwrap_or_else(stuck)
    }
}

impl Read for &Limited<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.to.set_read_timeout(self.left()?)?;
        match { self.to }.read(buffer) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(self.waited()),
            done => done,
        }
    }
}

impl Write for &Limited<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        /// The system starts its wait again for each part that it could put out.
        const AT_ONCE: usize = 64 << 10;
        let bytes = &bytes[..bytes.len().min(AT_ONCE)];
        self.to.set_write_timeout(self.left()?)?;
        match { self.to }.write(bytes) {
            // It waited for the rest already, and must not do so again.
            Ok(n) if n < bytes.len() => Err(self.waited()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(self.waited()),
            done => done,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn say(mut to: impl Write, frame: Result<Vec<u8>, TooLong>) -> io::Result<()> {
    to.write_all(&frame.map_err(io::Error::other)?)
}

// ---- The new binary ----

/// Is the worker that hands over on this descriptor, if that one says so. Without its word, this
/// was a rehearsal, or a failure: then nothing here was touched.
pub fn take_over(from: i32) -> io::Result<()> {
    let from = UnixStream::from(sys::take(from)?);
    let mut worker = receive(&from)?;
    // Not before: `sys::take` knows by this flag what was handed over.
    sys::keep_open_files()?;
    let programs = worker.ends();
    say(&from, Tell::Ready { programs }.encode())?;
    let mut buffer = Vec::new();
    loop {
        match next(&from, &mut buffer)? {
            None => return Ok(()),
            Some(Handed::Tell(Tell::Go { copy })) => {
                // It ends right after it said this.
                sys::wait_for(copy);
                drop(from);
                worker.life = Life::without_server(!worker.programs.is_empty());
                return worker.work();
            }
            Some(_) => {}
        }
    }
}

fn next(mut from: impl Read, buffer: &mut Vec<u8>) -> io::Result<Option<Handed<'_>>> {
    let frame = frame::read(&mut from, buffer).map_err(io::Error::other)?;
    frame
        .map(Handed::decode)
        .transpose()
        .map_err(io::Error::other)
}

/// Reads everything, and takes the descriptors.
fn receive(from: &UnixStream) -> io::Result<Worker> {
    let bad = |why: &str| io::Error::other(format!("the hand-over makes no sense: {why}"));
    let mut buffer = Vec::new();
    let Some(Handed::Tell(Tell::Worker(about))) = next(from, &mut buffer)? else {
        return Err(bad("it does not start with the worker"));
    };
    if !matches!(VERSIONS.agree(about.versions), Agreement::Agreed { .. }) {
        return Err(bad("the versions do not fit"));
    }
    let state = PathBuf::from(OsString::from(about.state));
    // The limit of this process is raised already, but maybe not as far as this binary can.
    OpenFiles::raise()?;
    let mut worker = Worker {
        waiter: Waiter::new()?,
        listener: UnixListener::from(sys::take(about.listener)?),
        socket: state.join("socket"),
        state,
        lock: sys::take(about.lock)?.into(),
        project: about.project,
        machine: about.machine,
        files: OpenFiles::from_numbers(about.files),
        life: Life::without_server(false),
        guests: Vec::new(),
        server: None,
        programs: BTreeMap::new(),
        buffer: vec![0; super::BUFFER],
    };
    loop {
        let (id, piece) = match next(from, &mut buffer)? {
            None => return Err(bad("it is cut")),
            Some(Handed::Tell(Tell::Whole {})) => break,
            Some(Handed::Tell(Tell::Program(program))) => {
                let id = program.listed.program;
                let program = Program::take_over(program)?;
                if worker.programs.insert(id, program).is_some() {
                    return Err(bad("a program is there twice"));
                }
                continue;
            }
            Some(Handed::Tell(Tell::Size { program, at, size })) => {
                (program, Piece::Size { at, size })
            }
            Some(Handed::State(State {
                program,
                at,
                size,
                bytes,
            })) => {
                let bytes = bytes.to_vec();
                (program, Piece::State(Saved { at, size, bytes }))
            }
            Some(Handed::Output(Output {
                program,
                at,
                time,
                bytes,
            })) => (program, Piece::Output { at, time, bytes }),
            Some(Handed::Input(Input { program, bytes, .. })) => (program, Piece::Input(bytes)),
            Some(Handed::Tell(_) | Handed::Unknown) => continue,
        };
        let program = worker.programs.get_mut(&id);
        program
            .ok_or_else(|| bad("a piece of no program"))?
            .restore(piece)?;
    }
    match worker.programs.values().all(Program::is_whole) {
        true => Ok(worker),
        false => Err(bad("a terminal has no size")),
    }
}
