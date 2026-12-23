//! What the worker needs from the system and the standard library does not have. Every `unsafe` of
//! the worker is here, behind functions that are safe to call.
//!
//! `open_terminal`, `resize`, and `foreground` are adapted from Kea v1 (`crates/serve/src/pty.rs`,
//! see `NOTICE.md`).

use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr;
use std::time::Duration;

use kea_protocol::worker::{Exit, Process, Signal, Size, Time};
use libc::{c_int, pid_t};

fn check(result: c_int) -> io::Result<c_int> {
    match result {
        -1 => Err(io::Error::last_os_error()),
        done => Ok(done),
    }
}

// ---- Waiting ----

/// Lets [`Waiter::wait`] also wake when a program ends.
pub struct Waiter {
    /// The signals that are blocked while it waits: not `SIGCHLD`.
    blocked: libc::sigset_t,
}

/// What can go on after a wait.
pub struct Ready {
    read: libc::fd_set,
}

impl Waiter {
    /// `SIGCHLD` is blocked from here on, except in `wait`. So one that comes just before the wait
    /// still ends it.
    pub fn new() -> io::Result<Waiter> {
        extern "C" fn wake(_: c_int) {}
        // SAFETY: Zeroed sets and actions are valid to write to, every pointer is to a local, and
        // the handler does nothing, so it is safe at any moment.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = wake as extern "C" fn(c_int) as usize;
            action.sa_flags = libc::SA_NOCLDSTOP;
            check(libc::sigaction(libc::SIGCHLD, &action, ptr::null_mut()))?;

            let mut child: libc::sigset_t = std::mem::zeroed();
            let mut blocked: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut child);
            libc::sigaddset(&mut child, libc::SIGCHLD);
            match libc::pthread_sigmask(libc::SIG_BLOCK, &child, &mut blocked) {
                0 => {}
                error => return Err(io::Error::from_raw_os_error(error)),
            }
            libc::sigdelset(&mut blocked, libc::SIGCHLD);
            Ok(Waiter { blocked })
        }
    }

    /// Waits until one of these can be read or written, a program ended, or the time is over.
    /// `select`, because the manual of macOS says that its `poll` does not support devices.
    pub fn wait(
        &self,
        read: &[RawFd],
        write: &[RawFd],
        time: Option<Duration>,
    ) -> io::Result<Ready> {
        let set = |fds: &[RawFd]| {
            // SAFETY: A zeroed set is an empty one, and each number fits into it.
            unsafe {
                let mut set: libc::fd_set = std::mem::zeroed();
                (fds.iter().filter(|fd| fits(**fd))).for_each(|fd| libc::FD_SET(*fd, &mut set));
                set
            }
        };
        let (mut readable, mut writable) = (set(read), set(write));
        let most = read.iter().chain(write).max().map_or(0, |fd| fd + 1);
        let time = time.map(|time| libc::timespec {
            tv_sec: time.as_secs() as libc::time_t,
            tv_nsec: time.subsec_nanos().into(),
        });
        // SAFETY: Every pointer is to a local, or null where that means "none".
        let done = check(unsafe {
            libc::pselect(
                most.min(libc::FD_SETSIZE as c_int),
                &mut readable,
                &mut writable,
                ptr::null_mut(),
                time.as_ref().map_or(ptr::null(), ptr::from_ref),
                &self.blocked,
            )
        });
        match done {
            Ok(_) => Ok(Ready { read: readable }),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(Ready { read: set(&[]) }),
            Err(e) => Err(e),
        }
    }
}

impl Ready {
    pub fn readable(&self, fd: RawFd) -> bool {
        // SAFETY: The set was made by `wait`, and the number fits into it.
        fits(fd) && unsafe { libc::FD_ISSET(fd, &self.read) }
    }
}

fn fits(fd: RawFd) -> bool {
    (0..libc::FD_SETSIZE as RawFd).contains(&fd)
}

/// How many bytes came on this socket and were not read yet.
pub fn unread(socket: &impl AsRawFd) -> usize {
    let mut count: c_int = 0;
    // SAFETY: Writes one number to a local. On an error it stays 0.
    unsafe { libc::ioctl(socket.as_raw_fd(), libc::FIONREAD, &mut count) };
    usize::try_from(count).unwrap_or(0)
}

/// Whether a program can keep this descriptor, so that some stay free for connections and for the
/// next start. The system gives the lowest free number, so the number says how many there are.
pub fn has_room_after(fd: RawFd) -> bool {
    const SPARE: libc::rlim_t = 16;
    let mut limit = MaybeUninit::<libc::rlimit>::uninit();
    // SAFETY: `getrlimit` fills the struct when it gives no error.
    let limit = unsafe {
        match check(libc::getrlimit(libc::RLIMIT_NOFILE, limit.as_mut_ptr())) {
            Ok(_) => limit.assume_init().rlim_cur,
            Err(_) => return false,
        }
    };
    (fd as libc::rlim_t) < limit.min(libc::FD_SETSIZE as _).saturating_sub(SPARE)
}

/// How many files a process may have open: the soft and the hard limit.
#[derive(Clone, Copy)]
pub struct OpenFiles(libc::rlimit);

impl OpenFiles {
    /// Lets this process open as many files as [`Waiter::wait`] can wait for, or as many as the
    /// hard limit allows. macOS starts with 256. Gives the limits from before, for the programs.
    pub fn raise() -> io::Result<OpenFiles> {
        let mut limits = MaybeUninit::<libc::rlimit>::uninit();
        // SAFETY: `getrlimit` fills the struct when it gives no error, and `setrlimit` reads one.
        unsafe {
            check(libc::getrlimit(libc::RLIMIT_NOFILE, limits.as_mut_ptr()))?;
            let before = limits.assume_init();
            // Far below `OPEN_MAX`, above which macOS refuses a soft limit.
            let most = before.rlim_max.min(libc::FD_SETSIZE as _);
            if before.rlim_cur < most {
                let raised = libc::rlimit {
                    rlim_cur: most,
                    ..before
                };
                check(libc::setrlimit(libc::RLIMIT_NOFILE, &raised))?;
            }
            Ok(OpenFiles(before))
        }
    }
}

/// The clock of the protocol: the same for all processes, and it goes on while the machine sleeps.
pub fn now() -> Time {
    #[cfg(target_os = "linux")]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    #[cfg(target_os = "macos")]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC_RAW;
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: Writes to a local. It cannot fail: both systems have the clock.
    unsafe { libc::clock_gettime(CLOCK, &mut time) };
    Time(time.tv_sec as u64 * 1000 + time.tv_nsec as u64 / 1_000_000)
}

// ---- Files and terminals ----

/// Nothing that this process has open goes through `exec`, except stdin, stdout, and stderr. What
/// the worker opens itself is like that from the start, but whoever started it can have left more.
///
/// `/dev/fd` and not `close_range`, which macOS and older kernels of Linux do not have.
pub fn keep_open_files() -> io::Result<()> {
    for entry in std::fs::read_dir("/dev/fd")? {
        let name = entry?.file_name();
        let Some(fd) = name.to_str().and_then(|name| name.parse::<RawFd>().ok()) else {
            continue;
        };
        if fd > 2 {
            // SAFETY: Changes only a flag. The number is open: nothing closes one meanwhile,
            // because this process has one thread.
            check(unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) })?;
        }
    }
    Ok(())
}

/// Runs `make`, and only this user can open the files and sockets that it makes.
pub fn private<T>(make: impl FnOnce() -> T) -> T {
    // SAFETY: Only changes a number of this process, which has one thread.
    let before = unsafe { libc::umask(0o077) };
    let made = make();
    // SAFETY: As above. The programs must get the usual one.
    unsafe { libc::umask(before) };
    made
}

pub fn can_enter(folder: &Path) -> bool {
    let Ok(path) = CString::new(folder.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: Reads a C string.
    folder.is_dir() && unsafe { libc::access(path.as_ptr(), libc::X_OK) } == 0
}

pub fn set_nonblocking(file: &impl AsRawFd) -> io::Result<()> {
    let fd = file.as_raw_fd();
    // SAFETY: Changes only the flags of an open descriptor.
    unsafe {
        let flags = check(libc::fcntl(fd, libc::F_GETFL))?;
        check(libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK))?;
    }
    Ok(())
}

/// A new terminal: the worker's side, and the one of the program.
pub fn open_terminal(size: Size) -> io::Result<(File, File)> {
    let open = |path: &OsStr| {
        let mut options = File::options();
        (options.read(true).write(true).custom_flags(libc::O_NOCTTY)).open(path)
    };
    // What `posix_openpt` opens on both systems. Opened directly, it is close-on-exec from the
    // start, which macOS does not document for `posix_openpt`.
    let ours = open(OsStr::new("/dev/ptmx"))?;
    let fd = ours.as_raw_fd();
    // SAFETY: `fd` is the worker's side of a terminal. `ptsname` has one buffer for the whole
    // process, which has one thread, and the name is used before the next call.
    let theirs = unsafe {
        check(libc::grantpt(fd))?;
        check(libc::unlockpt(fd))?;
        let name = libc::ptsname(fd);
        if name.is_null() {
            return Err(io::Error::last_os_error());
        }
        open(OsStr::from_bytes(CStr::from_ptr(name).to_bytes()))?
    };
    // Backspace takes a whole letter, also where the system edits the line (`cat`, `read`), as in
    // any terminal. Linux has this off in a new one.
    let mut modes = MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `tcgetattr` fills the struct when it gives no error.
    unsafe {
        check(libc::tcgetattr(theirs.as_raw_fd(), modes.as_mut_ptr()))?;
        let mut modes = modes.assume_init();
        modes.c_iflag |= libc::IUTF8;
        check(libc::tcsetattr(theirs.as_raw_fd(), libc::TCSANOW, &modes))?;
    }
    resize(&ours, size)?;
    set_nonblocking(&ours)?;
    Ok((ours, theirs))
}

/// Gives the terminal a new size. Its programs get `SIGWINCH`.
pub fn resize(terminal: &File, size: Size) -> io::Result<()> {
    // The system has 16 bits for the pixels of the whole terminal.
    let size = libc::winsize {
        ws_row: size.rows.get(),
        ws_col: size.cols.get(),
        ws_xpixel: size.cols.get().saturating_mul(size.cell_width),
        ws_ypixel: size.rows.get().saturating_mul(size.cell_height),
    };
    // SAFETY: The descriptor is open, and the call reads a `winsize`.
    check(unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCSWINSZ as _, &raw const size) })?;
    Ok(())
}

/// Lets the output of the terminal go on, as `Ctrl+Q` does.
pub fn go_on(terminal: &File) {
    // SAFETY: Only acts on an open descriptor. An error means that nothing held it.
    unsafe { libc::tcflow(terminal.as_raw_fd(), libc::TCOON) };
}

/// The process group in the foreground of the terminal. Never 0 or 1, which are nobody's here.
pub fn foreground(terminal: &File) -> Option<u32> {
    // SAFETY: Only asks about an open descriptor.
    let group = unsafe { libc::tcgetpgrp(terminal.as_raw_fd()) };
    u32::try_from(group).ok().filter(|group| *group > 1)
}

// ---- Processes ----

/// What the new process gets before it runs the command.
#[derive(Clone, Copy)]
pub enum Session {
    /// A session of its own, whose terminal is its stdin.
    WithTerminal,
    WithoutTerminal,
}

/// Starts `command` in a new session, with every signal as usual, and with these limits: a program
/// must see the ones that it would have without the worker.
pub fn spawn(command: &mut Command, session: Session, files: OpenFiles) -> io::Result<u32> {
    let prepare = move || {
        // SAFETY: Between `fork` and `exec` only functions are called that are allowed there, on
        // this process alone. `setrlimit` is not in the list of POSIX, but on both systems it is
        // only a system call.
        unsafe {
            // A server that was started with `nohup` ignores `SIGHUP`, and a program would inherit
            // that from it through the worker. Then nothing could close its pane. The two that
            // cannot be changed give an error, which does not matter.
            for signal in 1..32 {
                libc::signal(signal, libc::SIG_DFL);
            }
            let mut none = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, ptr::null_mut());
            check(libc::setrlimit(libc::RLIMIT_NOFILE, &files.0))?;
            check(libc::setsid())?;
            if let Session::WithTerminal = session {
                check(libc::ioctl(0, libc::TIOCSCTTY as _, 0))?;
            }
        }
        Ok(())
    };
    // SAFETY: See `prepare`. It takes no memory and no lock.
    unsafe { command.pre_exec(prepare) };
    // Dropping the `Child` does nothing: its end is collected by its process ID.
    command.spawn().map(|child| child.id())
}

/// How this child ended, once it has. It is not collected, so its process ID stays its own.
pub fn exit_of(pid: u32) -> Option<Exit> {
    let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: Zeroed, the struct says "no process", and `waitid` fills all that is read here.
    let (code, status) = unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        match check(libc::waitid(libc::P_PID, pid, &mut info, options)) {
            Ok(_) if info.si_pid() == 0 => return None,
            Ok(_) => (info.si_code, info.si_status()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return None,
            // Not a child: nobody can say how it ended.
            Err(_) => return Some(Exit::Unknown),
        }
    };
    Some(match code {
        libc::CLD_EXITED => Exit::Code(status),
        _ => Exit::Signal(status),
    })
}

/// Collects a child that ended. From here on, its process ID can go to another process.
pub fn collect(pid: u32) {
    // SAFETY: Only asks about a child of this process, and does not wait.
    unsafe { libc::waitpid(pid as pid_t, ptr::null_mut(), libc::WNOHANG) };
}

/// Who gets a signal.
#[derive(Clone, Copy)]
pub enum Receiver {
    Process(u32),
    Group(u32),
}

/// Sends a signal. A receiver that is gone counts as done.
pub fn signal(to: Receiver, signal: Signal) -> io::Result<()> {
    let to = match to {
        Receiver::Process(pid) => pid as pid_t,
        Receiver::Group(group) => -(group as pid_t),
    };
    let signal = match signal {
        Signal::Hup => libc::SIGHUP,
        Signal::Int => libc::SIGINT,
        Signal::Quit => libc::SIGQUIT,
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
        Signal::Cont => libc::SIGCONT,
    };
    // SAFETY: Only sends a signal. `to` is never 0 or -1, which mean many processes: both IDs come
    // from the system and are above 1.
    match check(unsafe { libc::kill(to, signal) }) {
        Err(e) if e.raw_os_error() != Some(libc::ESRCH) => Err(e),
        _ => Ok(()),
    }
}

/// Every process in the session, without those that ended and were not collected yet.
#[cfg(target_os = "linux")]
pub fn session(session: u32) -> io::Result<Vec<Process>> {
    use kea_protocol::text::Text;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        // One that ended since the folder was read has no file any more.
        let Ok(stat) = std::fs::read(entry.path().join("stat")) else {
            continue;
        };
        // `pid (name) state parent group session …`. The name can have spaces and brackets.
        let (Some(open), Some(close)) = (
            stat.iter().position(|b| *b == b'('),
            stat.iter().rposition(|b| *b == b')'),
        ) else {
            continue;
        };
        let after = String::from_utf8_lossy(&stat[close + 1..]);
        let mut fields = after.split_whitespace();
        let (state, _parent) = (fields.next(), fields.next());
        let mut number = || fields.next().and_then(|field| field.parse::<u32>().ok());
        let (Some(group), Some(its_session)) = (number(), number()) else {
            continue;
        };
        if its_session == session && !matches!(state, Some("Z" | "X")) {
            let name = Text::from(OsString::from_vec(stat[open + 1..close].to_vec()));
            found.push(Process { pid, group, name });
        }
    }
    Ok(found)
}

#[cfg(target_os = "macos")]
pub fn session(session: u32) -> io::Result<Vec<Process>> {
    use kea_protocol::text::Text;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    // From `sys/proc_info.h`; the `libc` crate does not have it.
    const PROC_ALL_PIDS: u32 = 1;
    // `proc_listpids` says 0 for an error, and there is always a process.
    let listed = |bytes: c_int| match usize::try_from(bytes) {
        Ok(0) | Err(_) => Err(io::Error::last_os_error()),
        Ok(bytes) => Ok(bytes),
    };
    let size = size_of::<pid_t>();
    // SAFETY: Without a buffer, it only says how many bytes it needs.
    let bytes = listed(unsafe { libc::proc_listpids(PROC_ALL_PIDS, 0, ptr::null_mut(), 0) })?;
    // Room for processes that start before the next call.
    let mut pids: Vec<pid_t> = vec![0; bytes / size + 64];
    // SAFETY: Writes at most the length of the buffer, and says how much.
    let bytes = listed(unsafe {
        let len = (pids.len() * size) as c_int;
        libc::proc_listpids(PROC_ALL_PIDS, 0, pids.as_mut_ptr().cast(), len)
    })?;
    pids.truncate(bytes / size);

    let mut found = Vec::new();
    for pid in pids.into_iter().filter(|pid| *pid > 0) {
        let mut name = vec![0_u8; 256];
        // SAFETY: Only asks about a process, which can be gone: then the answer is an error, or no
        // name. One of another user, such as `sudo`, has no name either, and stays in the list.
        // `proc_name` writes at most the length of the buffer.
        let (group, len) = unsafe {
            if libc::getsid(pid) != session as pid_t {
                continue;
            }
            let len = libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32);
            (libc::getpgid(pid), len)
        };
        let Ok(group) = u32::try_from(group) else {
            continue;
        };
        name.truncate(usize::try_from(len).unwrap_or(0));
        let name = Text::from(OsString::from_vec(name));
        found.push(Process {
            pid: pid as u32,
            group,
            name,
        });
    }
    Ok(found)
}
