//! One program with its output, and every state that it can be in.

use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::process::{Command, Stdio};

use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use kea_protocol::worker::{
    self as wire, Exit, Input, Place, Process, Processes, ProgramId, ProgramState, Signal, Size,
    Start, Target, Time,
};

use crate::log::{Log, Saved};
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

fn too_many() -> No {
    let why = "this project has too many programs: its worker cannot open more files";
    no(Reason::System, why)
}

/// Input that does not reach the program: how much, in bytes, and why.
pub struct Dropped {
    pub bytes: u64,
    pub reason: Reason,
}

pub struct Program {
    pid: u32,
    command: Text,
    folder: Text,
    kind: Kind,
    /// The worker's side of the terminal, or of the pipe with stdout and stderr. A terminal stays
    /// open until the program is forgotten: closing it hangs up what still uses it.
    output: File,
    source: Source,
    pace: Pace,
    life: Life,
    log: Log,
}

enum Kind {
    Terminal {
        /// The program's side, open as long as the worker's. When the last one closes it, macOS
        /// waits 0.6 seconds for the worker to read, and then drops the output. While it is open
        /// here, a program that ends waits until all is read.
        _theirs: File,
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
    /// Nothing more comes: no process has the other side of the pipe open, or macOS took the
    /// terminal away from everybody, because its program ended.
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
        let (output, theirs, stdin) = pipes().map_err(|e| not_opened(&e))?;
        if !sys::has_room_after(theirs.as_raw_fd()) {
            return Err(too_many());
        }
        let clone = || theirs.try_clone().map_err(|e| not_opened(&e));
        run.stdin(stdin).stdout(clone()?).stderr(clone()?);

        let (kind, session) = match size {
            Some(_) => {
                let kind = Kind::Terminal {
                    _theirs: theirs,
                    answered: Place(0),
                    input: VecDeque::new(),
                };
                (kind, Session::WithTerminal)
            }
            None => (Kind::Plain, Session::WithoutTerminal),
        };
        let pid = sys::spawn(&mut run, session, files).map_err(|e| not_started(&e, to))?;
        Ok(Program {
            pid,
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

    /// Notes if the process ended.
    pub fn look_for_exit(&mut self) {
        if let Life::Running = self.life
            && let Some(exit) = sys::exit_of(self.pid)
        {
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
        let Kind::Terminal {
            answered, input, ..
        } = &mut self.kind
        else {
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
        *answered = new.answers.max(*answered);
        input.extend(new.bytes);
        self.write()
    }

    /// Gives the program the input that waits, as far as it takes it. All of the rest is dropped
    /// when the program ended, because nobody will ever read it. Linux gives no error then.
    pub fn write(&mut self) -> Result<(), Dropped> {
        let Kind::Terminal { input, .. } = &mut self.kind else {
            return Ok(());
        };
        while !input.is_empty() {
            let written = match self.life {
                Life::Running => self.output.write(input.as_slices().0),
                Life::Draining { .. } | Life::Ended { .. } => Err(ErrorKind::BrokenPipe.into()),
            };
            match written {
                Ok(0) => break,
                Ok(n) => drop(input.drain(..n)),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    let bytes = input.len() as u64;
                    input.clear();
                    let reason = Reason::Ended;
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

    pub fn signal(&self, to: Target, signal: Signal) -> Result<(), No> {
        let over = self.ended().is_some();
        let sent = match to {
            Target::Foreground if matches!(self.kind, Kind::Plain) => {
                return Err(no(Reason::NoTerminal, "the program has no terminal"));
            }
            Target::Foreground | Target::Program if over => return Err(ended()),
            Target::Foreground => sys::session(self.pid).and_then(|all| {
                self.foreground(&all)
                    .map_or(Ok(()), |group| sys::signal(Receiver::Group(group), signal))
            }),
            Target::Program => sys::signal(Receiver::Process(self.pid), signal),
            Target::Session => self.signal_session(signal),
        };
        if let (Signal::Kill, Kind::Terminal { .. }) = (signal, &self.kind) {
            // On macOS, one that ends while `Ctrl+S` holds its output waits, and no signal helps.
            sys::go_on(&self.output);
        }
        sent.map_err(|e| system(&e))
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
    /// Between the list and the signal is a very short time in which a process can end and its
    /// number go to a stranger. On Linux, a `pidfd` can close this gap later.
    fn signal_session(&self, signal: Signal) -> io::Result<()> {
        /// A program that starts others all the time must not hold up the worker.
        const MOST_LOOKS: usize = 20;
        let mut known = BTreeSet::new();
        let (mut reached, mut denied) = (false, None);
        for _ in 0..MOST_LOOKS {
            let mut found = false;
            for process in sys::session(self.pid)? {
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
            Some(e) if !reached => Err(e),
            _ => Ok(()),
        }
    }

    pub fn inspect(&self) -> Result<Processes, No> {
        let mut processes = sys::session(self.pid).map_err(|e| system(&e))?;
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
                sys::collect(self.pid);
                Ok(())
            }
        }
    }
}

fn ended() -> No {
    no(Reason::Ended, "the program ended")
}

/// Any step of a start can be the one that needs a file too many.
fn not_opened(e: &io::Error) -> No {
    match e.raw_os_error() {
        Some(libc::EMFILE | libc::ENFILE) => too_many(),
        _ => system(e),
    }
}

/// The system gives one error for the folder, the command, and the new process together.
fn not_started(e: &io::Error, folder: &Path) -> No {
    if let Some(libc::EAGAIN | libc::ENOMEM | libc::EMFILE | libc::ENFILE | libc::E2BIG) =
        e.raw_os_error()
    {
        not_opened(e)
    } else if !sys::can_enter(folder) {
        no(Reason::Folder, format!("the folder cannot be entered: {e}"))
    } else {
        no(
            Reason::Command,
            format!("the command cannot be started: {e}"),
        )
    }
}
