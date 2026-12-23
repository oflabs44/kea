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
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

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
        let ties = (self.programs.values())
            .map(Program::tie_of_copy)
            .collect::<io::Result<Vec<_>>>();
        let ties = match ties {
            Ok(ties) => ties,
            Err(e) => return no(Reason::Rehearsal, format!("there is no way back: {e}")),
        };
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
                self.run(binary, &theirs);
                sys::leave()
            }
            Fork::Parent { child } => {
                drop(theirs);
                let done = self.offer(&ours);
                sys::end_child(child);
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
    /// or takes nothing and says nothing for [`PATIENCE`].
    fn offer(&self, to: &UnixStream) -> io::Result<()> {
        to.set_write_timeout(Some(PATIENCE))?;
        to.set_read_timeout(Some(PATIENCE))?;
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

        // Exactly one frame, so that one that talks nonsense cannot do so for ever.
        let mut buffer = Vec::new();
        let answer = match frame::read(&mut &*to, &mut buffer) {
            Ok(Some(frame)) => Handed::decode(frame).map_err(io::Error::other)?,
            Ok(None) => return Err(io::Error::other("the new binary ended")),
            Err(frame::FrameError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::Error::other("the new binary does not answer"));
            }
            Err(e) => return Err(io::Error::other(e)),
        };
        match answer {
            Handed::Tell(Tell::Ready { programs }) if programs == self.ends() => Ok(()),
            _ => Err(io::Error::other("the new binary does not have everything")),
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

fn say(to: &UnixStream, frame: Result<Vec<u8>, TooLong>) -> io::Result<()> {
    let mut to = to;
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

fn next<'a>(from: &UnixStream, buffer: &'a mut Vec<u8>) -> io::Result<Option<Handed<'a>>> {
    let mut from = from;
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
