//! One program with its output, and every state that it can be in.

use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::process::{Command, Stdio};

use kea_protocol::frame::TooLong;
use kea_protocol::handover::{self, Tie};
use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use kea_protocol::worker::{
    self as wire, Exit, Input, Place, Process, Processes, ProgramId, ProgramState, Signal, Size,
    Start, Target, Time,
};

use crate::log::{Log, Next, Saved, Watch};
use crate::sys::{self, OpenFiles, Receiver, Session};

/// The most output that is read from one program before the others get their turn, in bytes.
const TURN: usize = 64 << 10;

/// More than a terminal or a pipe holds, in bytes. So after this much, everything that was in it
/// when the program ended is read, also when another process goes on writing.
const HELD_BY_THE_SYSTEM: usize = 1 << 20;

/// So much input may wait for a program that does not read, in bytes. The next frame is dropped.
const INPUT: usize = 1 << 20;

/// Why something is not done. The text is for a person, and never repeats a value of the request.
pub struct No {
    pub reason: Reason,
    pub why: String,
}

pub fn no(reason: Reason, why: impl Into<String>) -> No {
    let why = why.into();
    No { reason, why }
}

fn system(e: &io::Error) -> No {
    no(Reason::System, e.to_string())
}

/// Input that does not reach the program: how much, in bytes, and why.
pub struct Dropped {
    pub bytes: u64,
    pub reason: Reason,
}

pub struct Program {
    pid: u32,
    tie: Tie,
    command: Text,
    folder: Text,
    kind: Kind,
    /// The worker's side of the terminal, or of the pipe with stdout and stderr. A terminal stays
    /// open until the program is forgotten, also when no process has it open: closing it hangs up
    /// a program that only closed its own side.
    output: File,
    source: Source,
    pace: Pace,
    life: Life,
    log: Log,
}

enum Kind {
    Terminal {
        /// Questions before this place have their answers.
        answered: Place,
        /// Input that the program did not take yet.
        input: VecDeque<u8>,
    },
    Plain,
}

/// Whether output can come.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Open,
    /// No process has the other side open. A terminal can be opened again, by a program that asks
    /// for a password on `/dev/tty`.
    HungUp,
}

/// Which time new output gets.
#[derive(Clone, Copy)]
enum Pace {
    /// The time when it is read.
    Current,
    /// The worker stopped reading then, and has not caught up yet. What it reads now may have
    /// waited since.
    Behind { since: Time },
}

/// `Running` → `Draining` → `Ended`. Then the program is forgotten.
#[derive(Clone, Copy)]
enum Life {
    Running,
    /// The process ended, and the system may still hold output of it: at most `left` bytes. For
    /// the server it still runs.
    Draining {
        exit: Exit,
        left: usize,
    },
    /// Everything that it wrote is before `end`.
    Ended {
        exit: Exit,
        end: Place,
    },
}

impl Program {
    /// Starts a program: in a terminal of this size, or without one. `files` is for the program.
    pub fn start(start: Start, size: Option<Size>, files: OpenFiles) -> Result<Program, No> {
        let (command, folder) = (start.command.clone(), start.folder.clone());
        let to = OsString::from(start.folder);
        let to = Path::new(&to);
        if !to.is_absolute() {
            return Err(no(Reason::InvalidParams, "the folder is not absolute"));
        }

        let mut run = Command::new(OsString::from(start.command));
        run.args(start.args.into_iter().map(OsString::from))
            .current_dir(to)
            .env_clear()
            .envs((start.env.0.into_iter()).map(|(k, v)| (OsString::from(k), OsString::from(v))));
        let pipes = || -> io::Result<(File, File, Stdio)> {
            Ok(match size {
                Some(size) => {
                    let (ours, theirs) = sys::open_terminal(size)?;
                    let stdin = theirs.try_clone()?.into();
                    (ours, theirs, stdin)
                }
                None => {
                    let (ours, theirs) = io::pipe()?;
                    sys::set_nonblocking(&ours)?;
                    let [ours, theirs] =
                        [ours.into(), theirs.into()].map(<File as From<OwnedFd>>::from);
                    (ours, theirs, Stdio::null())
                }
            })
        };
        let (output, theirs, stdin) = pipes().map_err(|e| system(&e))?;
        if !sys::has_room_after(output.as_raw_fd()) {
            let why = "this project has too many programs: its worker cannot open more files";
            return Err(no(Reason::System, why));
        }
        let stdout = theirs.try_clone().map_err(|e| system(&e))?;
        run.stdin(stdin).stdout(stdout).stderr(theirs);

        let (kind, session) = match size {
            Some(_) => {
                let (answered, input) = (Place(0), VecDeque::new());
                (Kind::Terminal { answered, input }, Session::WithTerminal)
            }
            None => (Kind::Plain, Session::WithoutTerminal),
        };
        let pid = sys::spawn(&mut run, session, files).map_err(|e| not_started(&e, to))?;
        Ok(Program {
            pid,
            tie: Tie::Child,
            command,
            folder,
            kind,
            output,
            source: Source::Open,
            pace: Pace::Current,
            life: Life::Running,
            log: Log::new(size),
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn log(&self) -> &Log {
        &self.log
    }

    /// What the list of programs says.
    pub fn listed(&self, program: ProgramId) -> wire::Program {
        wire::Program {
            program,
            pid: self.pid,
            command: self.command.clone(),
            folder: self.folder.clone(),
            kind: match (&self.kind, self.log.size()) {
                (Kind::Terminal { answered, .. }, Some(size)) => wire::Kind::Terminal {
                    size,
                    answered: *answered,
                },
                _ => wire::Kind::Plain,
            },
            state: match self.life {
                Life::Running | Life::Draining { .. } => ProgramState::Running,
                Life::Ended { exit, .. } => ProgramState::Ended(exit),
            },
            end: self.log.end(),
        }
    }

    // ---- What the loop asks ----

    /// The descriptor to wait for, while output can come.
    pub fn readable(&self) -> Option<RawFd> {
        (self.source == Source::Open).then(|| self.output.as_raw_fd())
    }

    /// The descriptor to wait for, while input waits.
    pub fn writable(&self) -> Option<RawFd> {
        match &self.kind {
            Kind::Terminal { input, .. } if !input.is_empty() => Some(self.output.as_raw_fd()),
            _ => None,
        }
    }

    /// Whether the program must be read now, also when nothing says that output is there. Only an
    /// empty terminal says that all output of an ended program came, or that the worker has caught
    /// up after a hold.
    pub fn drains(&self) -> bool {
        matches!(self.life, Life::Draining { .. }) || matches!(self.pace, Pace::Behind { .. })
    }

    /// Whether to look now and then if somebody opened the terminal again: nothing says so.
    pub fn can_be_opened_again(&self) -> bool {
        let running = matches!(self.life, Life::Running);
        let terminal = matches!(self.kind, Kind::Terminal { .. });
        self.source == Source::HungUp && running && terminal
    }

    /// Whether to look now and then if it ended: the system tells only a parent.
    pub fn ends_unseen(&self) -> bool {
        matches!((self.life, self.tie), (Life::Running, Tie::Adopted { .. }))
    }

    /// Notes if the process ended.
    pub fn look_for_exit(&mut self) {
        let Life::Running = self.life else { return };
        let exit = match self.tie {
            Tie::Child => sys::exit_of(self.pid),
            // One that cannot be asked about still runs: `exec sudo` on macOS.
            Tie::Adopted { started } => sys::started(self.pid)
                .is_ok_and(|now| now.is_none() || now != started)
                .then_some(Exit::Unknown),
        };
        if let Some(exit) = exit {
            let left = HELD_BY_THE_SYSTEM;
            self.life = Life::Draining { exit, left };
        }
    }

    /// The program is not read now, because its watcher is slow. So it waits, as with any slow
    /// terminal.
    pub fn hold(&mut self) {
        if let Pace::Current = self.pace {
            self.pace = Pace::Behind { since: sys::now() };
        }
    }

    /// Takes in what the program wrote, up to [`TURN`].
    pub fn read(&mut self, buffer: &mut [u8]) {
        let mut taken = 0;
        let emptied = loop {
            if taken >= TURN {
                break false;
            }
            match self.output.read(buffer) {
                Ok(0) => {
                    self.source = Source::HungUp;
                    break true;
                }
                Ok(n) => {
                    self.source = Source::Open;
                    let time = match self.pace {
                        Pace::Current => sys::now(),
                        Pace::Behind { since } => since,
                    };
                    self.log.push(&buffer[..n], time);
                    taken += n;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    self.source = Source::Open;
                    break true;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                // Linux says `EIO` where macOS says "end of file".
                Err(_) => {
                    self.source = Source::HungUp;
                    break true;
                }
            }
        };
        if emptied {
            self.pace = Pace::Current;
        }
        if let Life::Draining { exit, left } = self.life {
            let left = left.saturating_sub(taken);
            self.life = match emptied || left == 0 {
                true => Life::Ended {
                    exit,
                    end: self.log.end(),
                },
                false => Life::Draining { exit, left },
            };
        }
    }

    /// How the program ended, and the end of its output, once all of that is here.
    pub fn ended(&self) -> Option<(Exit, Place)> {
        match self.life {
            Life::Ended { exit, end } => Some((exit, end)),
            Life::Running | Life::Draining { .. } => None,
        }
    }

    // ---- What the server asks ----

    /// Takes the input whole, or nothing of it. That it answers something is noted in the same
    /// step, so that a later server never answers twice.
    pub fn input(&mut self, new: Input) -> Result<(), Dropped> {
        let bytes = new.bytes.len() as u64;
        let dropped = |reason| Err(Dropped { bytes, reason });
        let Kind::Terminal { answered, input } = &mut self.kind else {
            return dropped(Reason::NoTerminal);
        };
        let Life::Running = self.life else {
            return dropped(Reason::Ended);
        };
        if new.answers > self.log.end() {
            return dropped(Reason::NoSuchPlace);
        }
        if input.len() >= INPUT {
            return dropped(Reason::InputFull);
        }
        if self.source == Source::HungUp {
            return dropped(Reason::NoTerminal);
        }
        *answered = new.answers.max(*answered);
        input.extend(new.bytes);
        self.write()
    }

    /// Gives the program the input that waits, as far as it takes it. All of the rest is dropped
    /// when no process has the terminal open, because nobody will ever read it. Linux gives no
    /// error then.
    pub fn write(&mut self) -> Result<(), Dropped> {
        let Kind::Terminal { input, .. } = &mut self.kind else {
            return Ok(());
        };
        while !input.is_empty() {
            let written = match self.source {
                Source::Open => self.output.write(input.as_slices().0),
                Source::HungUp => Err(ErrorKind::BrokenPipe.into()),
            };
            match written {
                Ok(0) => break,
                Ok(n) => drop(input.drain(..n)),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    let bytes = input.len() as u64;
                    input.clear();
                    let reason = match self.life {
                        Life::Running => Reason::NoTerminal,
                        Life::Draining { .. } | Life::Ended { .. } => Reason::Ended,
                    };
                    return Err(Dropped { bytes, reason });
                }
            }
        }
        Ok(())
    }

    pub fn resize(&mut self, size: Size) -> Result<(), No> {
        let Kind::Terminal { .. } = self.kind else {
            return Err(no(Reason::NoTerminal, "the program has no terminal"));
        };
        let Life::Running = self.life else {
            return Err(ended());
        };
        sys::resize(&self.output, size).map_err(|e| system(&e))?;
        self.log.resize(size);
        Ok(())
    }

    pub fn save(&mut self, state: Saved) {
        if let Kind::Terminal { .. } = self.kind {
            self.log.save(state);
        }
    }

    /// Whether the process ID is still the one of this program, for sure. Everything that uses the
    /// ID asks this last: right before a signal, and right after a list, which is then of this
    /// program too.
    ///
    /// Between this and the signal is a very short time in which the program can end and its ID go
    /// to a stranger. On Linux, `pidfd_send_signal` can close this gap later.
    fn prove(&self) -> Result<(), No> {
        let proven = match self.tie {
            Tie::Child => true,
            Tie::Adopted { started } => {
                started.is_some() && sys::started(self.pid).is_ok_and(|now| now == started)
            }
        };
        let why = "after a failed update, the worker cannot prove which process this is";
        proven
            .then_some(())
            .ok_or_else(|| no(Reason::Unproven, why))
    }

    /// Every process in the session of this program.
    fn session(&self) -> Result<Vec<Process>, No> {
        let all = sys::session(self.pid).map_err(|e| system(&e))?;
        self.prove()?;
        Ok(all)
    }

    pub fn signal(&self, to: Target, signal: Signal) -> Result<(), No> {
        let to = match to {
            Target::Foreground if matches!(self.kind, Kind::Plain) => {
                return Err(no(Reason::NoTerminal, "the program has no terminal"));
            }
            Target::Foreground | Target::Program if self.ended().is_some() => return Err(ended()),
            Target::Foreground => match self.foreground(&self.session()?) {
                Some(group) => Receiver::Group(group),
                None => return Ok(()),
            },
            Target::Program => {
                self.prove()?;
                Receiver::Process(self.pid)
            }
            Target::Session => return self.signal_session(signal),
        };
        sys::signal(to, signal).map_err(|e| system(&e))
    }

    /// The group in the foreground of the terminal, if one of these processes of the session is in
    /// it. A system can still name a group whose processes are all gone, and by then the number
    /// can belong to a stranger.
    fn foreground(&self, session: &[Process]) -> Option<u32> {
        sys::foreground(&self.output)
            .filter(|group| session.iter().any(|process| process.group == *group))
    }

    /// Signals every process of the session, and looks again until there is no new one. An error
    /// only when no process could get it: one of another user, such as `sudo`, cannot.
    ///
    /// After a way back, it can look again only while the program itself lives. The gap of
    /// [`Program::prove`] is here for each process of the list.
    fn signal_session(&self, signal: Signal) -> Result<(), No> {
        /// A program that starts others all the time must not hold up the worker.
        const MOST_LOOKS: usize = 20;
        let mut known = BTreeSet::new();
        let (mut reached, mut denied) = (false, None);
        for _ in 0..MOST_LOOKS {
            let mut found = false;
            let all = match self.session() {
                // The signal ended the program, and with it the proof.
                Err(No {
                    reason: Reason::Unproven,
                    ..
                }) if !known.is_empty() => break,
                all => all?,
            };
            for process in all {
                if known.insert(process.pid) {
                    found = true;
                    match sys::signal(Receiver::Process(process.pid), signal) {
                        Ok(()) => reached = true,
                        Err(e) => denied = Some(e),
                    }
                }
            }
            if !found {
                break;
            }
        }
        match denied {
            Some(e) if !reached => Err(system(&e)),
            _ => Ok(()),
        }
    }

    pub fn inspect(&self) -> Result<Processes, No> {
        let mut processes = self.session()?;
        let foreground = match (&self.kind, self.life) {
            (Kind::Terminal { .. }, Life::Running) => self.foreground(&processes),
            _ => None,
        };
        if !matches!(self.life, Life::Running) {
            // Not collected, so a system may still list it.
            processes.retain(|process| process.pid != self.pid);
        }
        Ok(Processes {
            foreground,
            processes,
        })
    }

    /// Lets the process ID go. Only an ended program can be forgotten.
    pub fn forget(&self) -> Result<(), No> {
        match self.life {
            Life::Running | Life::Draining { .. } => {
                Err(no(Reason::Running, "the program still runs"))
            }
            Life::Ended { .. } => {
                // After a way back, the ID can be the one of another child by now.
                if self.tie == Tie::Child {
                    sys::collect(self.pid);
                }
                Ok(())
            }
        }
    }
}

// ---- Becoming another binary ----

impl Program {
    /// Whether the process ended, and its last output is still to be read.
    pub fn is_draining(&self) -> bool {
        matches!(self.life, Life::Draining { .. })
    }

    /// What this program is to a copy of the worker, if the copy has to go on without its parent.
    /// It must be asked while the worker is the parent. An error: the copy could prove nothing.
    pub fn tie_of_copy(&self) -> io::Result<Tie> {
        let started = match (self.tie, self.life) {
            (Tie::Adopted { .. }, _) => return Ok(self.tie),
            (Tie::Child, Life::Ended { .. }) => None,
            (Tie::Child, Life::Running | Life::Draining { .. }) => {
                let started = sys::started(self.pid)?;
                if started.is_none() && sys::exit_of(self.pid).is_none() {
                    return Err(io::Error::other("a program runs, and is not in the list"));
                }
                started
            }
        };
        Ok(Tie::Adopted { started })
    }

    /// The copy of the worker goes on: from now on it is not the parent.
    pub fn untie(&mut self, tie: Tie) {
        self.tie = tie;
    }

    /// The descriptor that the new binary needs.
    pub fn output(&self) -> RawFd {
        self.output.as_raw_fd()
    }

    /// Gives everything about this program to a new binary. It must be held, and not draining.
    pub fn hand_over(
        &self,
        program: ProgramId,
        say: &mut impl FnMut(Result<Vec<u8>, TooLong>) -> io::Result<()>,
    ) -> io::Result<()> {
        let since = match self.pace {
            Pace::Current => sys::now(),
            Pace::Behind { since } => since,
        };
        let about = handover::Program {
            listed: self.listed(program),
            output: self.output(),
            start: self.log.start(),
            since,
            tie: self.tie,
        };
        say(handover::Tell::Program(about).encode())?;
        if let Some(Saved { at, size, bytes }) = self.log.saved() {
            let (at, size) = (*at, *size);
            say(wire::State {
                program,
                at,
                size,
                bytes,
            }
            .encode())?;
        }
        let mut all = Watch::new(self.log.start());
        while let Some(next) = self.log.next(&mut all) {
            say(match next {
                Next::Size { at, size } => handover::Tell::Size { program, at, size }.encode(),
                Next::Output { at, time, bytes } => wire::Output {
                    program,
                    at,
                    time,
                    bytes,
                }
                .encode(),
                // Never: it begins where the log begins.
                Next::State(_) | Next::Cut { .. } => continue,
            })?;
        }
        if let Kind::Terminal { input, .. } = &self.kind {
            let (front, back) = input.as_slices();
            for bytes in front.chunks(TURN).chain(back.chunks(TURN)) {
                let answers = Place(0);
                say(Input {
                    program,
                    answers,
                    bytes,
                }
                .encode())?;
            }
        }
        Ok(())
    }

    /// A program that the binary before this one held. Its output and the rest come after this.
    pub fn take_over(from: handover::Program) -> io::Result<Program> {
        let wire::Program {
            pid,
            command,
            folder,
            kind,
            state,
            end,
            ..
        } = from.listed;
        Ok(Program {
            pid,
            tie: from.tie,
            command,
            folder,
            kind: match kind {
                wire::Kind::Terminal { answered, .. } => Kind::Terminal {
                    answered,
                    input: VecDeque::new(),
                },
                wire::Kind::Plain => Kind::Plain,
            },
            output: sys::take(from.output)?.into(),
            // The first read finds out.
            source: Source::Open,
            pace: Pace::Behind { since: from.since },
            life: match state {
                ProgramState::Running => Life::Running,
                ProgramState::Ended(exit) => Life::Ended { exit, end },
            },
            log: Log::from(from.start),
        })
    }

    /// Takes the next piece of what the binary before this one held, in its order.
    pub fn restore(&mut self, piece: Piece) -> io::Result<()> {
        let fits = match (piece, &mut self.kind) {
            (Piece::Output { at, time, bytes }, _) if at == self.log.end() => {
                self.log.push(bytes, time);
                true
            }
            (Piece::Size { at, size }, Kind::Terminal { .. }) if at == self.log.end() => {
                self.log.resize(size);
                true
            }
            (Piece::State(state), Kind::Terminal { .. }) => {
                self.log.restore(state);
                true
            }
            (Piece::Input(bytes), Kind::Terminal { input, .. }) => {
                input.extend(bytes);
                true
            }
            _ => false,
        };
        let why = "a piece of a program does not fit";
        fits.then_some(()).ok_or_else(|| io::Error::other(why))
    }

    /// Whether nothing is missing that this program needs.
    pub fn is_whole(&self) -> bool {
        matches!(self.kind, Kind::Terminal { .. }) == self.log.size().is_some()
    }
}

/// A part of a program that comes from the binary before this one.
pub enum Piece<'a> {
    State(Saved),
    Size {
        at: Place,
        size: Size,
    },
    Output {
        at: Place,
        time: Time,
        bytes: &'a [u8],
    },
    Input(&'a [u8]),
}

fn ended() -> No {
    no(Reason::Ended, "the program ended")
}

/// The system gives one error for the folder, the command, and the new process together.
fn not_started(e: &io::Error, folder: &Path) -> No {
    const NOT_THE_COMMAND: [i32; 5] = [
        libc::EAGAIN,
        libc::ENOMEM,
        libc::EMFILE,
        libc::ENFILE,
        libc::E2BIG,
    ];
    if e.raw_os_error()
        .is_some_and(|e| NOT_THE_COMMAND.contains(&e))
    {
        system(e)
    } else if !sys::can_enter(folder) {
        no(Reason::Folder, format!("the folder cannot be entered: {e}"))
    } else {
        no(
            Reason::Command,
            format!("the command cannot be started: {e}"),
        )
    }
}
