//! What the worker needs from the system and the standard library does not have. Every `unsafe` of
//! the worker is here, behind functions that are safe to call.
//!
//! `open_terminal`, `resize`, and `foreground` are adapted from Kea v1 (`crates/serve/src/pty.rs`,
//! see `NOTICE.md`).

use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::io::{self, PipeReader, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};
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

/// Lets [`Waiter::wait`] also wake when a program ends: the handler of `SIGCHLD` writes to a pipe.
///
/// Not `pselect` with a mask, which is made for this. macOS changes the mask in it without the lock
/// that the sender of a signal holds (`pselect_nocancel` and `psignal_internal` of XNU), so a signal
/// that comes at that moment can stay pending while the worker sleeps, and nobody hears of the end.
pub struct Waiter {
    /// Has something to read when a program ended since the last wait.
    ends: PipeReader,
}

/// The side of the pipe that the handler writes to. It is never closed.
static ENDS: AtomicI32 = AtomicI32::new(-1);

/// What can go on after a wait.
pub struct Ready {
    read: libc::fd_set,
}

impl Waiter {
    /// `SIGCHLD` is blocked from here on, except in `wait`, so it interrupts nothing else. A process
    /// has only one of these.
    pub fn new() -> io::Result<Waiter> {
        extern "C" fn wake(_: c_int) {
            // SAFETY: `write` is allowed in a handler. It never waits, and fails only when the pipe
            // is full, and then `wait` wakes too.
            unsafe { libc::write(ENDS.load(Ordering::Relaxed), [0_u8].as_ptr().cast(), 1) };
        }
        let (ends, into) = io::pipe()?;
        set_nonblocking(&ends)?;
        set_nonblocking(&into)?;
        ENDS.store(into.into_raw_fd(), Ordering::Relaxed);
        // SAFETY: A zeroed action is valid to write to, and the pointer is to a local.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = wake as extern "C" fn(c_int) as usize;
            action.sa_flags = libc::SA_NOCLDSTOP;
            check(libc::sigaction(libc::SIGCHLD, &action, ptr::null_mut()))?;
        }
        hear_ends(false)?;
        Ok(Waiter { ends })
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
        let ends = self.ends.as_raw_fd();
        let (mut readable, mut writable) = (set(read), set(write));
        // SAFETY: The number fits: it was one of the first, or `has_room_after` left room for it.
        unsafe { libc::FD_SET(ends, &mut readable) };
        let most = read.iter().chain(write).fold(ends, |a, b| a.max(*b)) + 1;
        let time = time.map(|time| libc::timespec {
            tv_sec: time.as_secs() as libc::time_t,
            tv_nsec: time.subsec_nanos().into(),
        });
        // From here on, an end is in the pipe before `pselect` looks, or interrupts it.
        hear_ends(true)?;
        // SAFETY: Every pointer is to a local, or null where that means "none".
        let done = check(unsafe {
            libc::pselect(
                most.min(libc::FD_SETSIZE as c_int),
                &mut readable,
                &mut writable,
                ptr::null_mut(),
                time.as_ref().map_or(ptr::null(), ptr::from_ref),
                ptr::null(),
            )
        });
        hear_ends(false)?;
        // Before the caller looks at the programs, so that a later end wakes again.
        while (&self.ends).read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
        match done {
            Ok(_) => Ok(Ready { read: readable }),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(Ready { read: set(&[]) }),
            Err(e) => Err(e),
        }
    }
}

/// Unblocks or blocks `SIGCHLD`.
fn hear_ends(hear: bool) -> io::Result<()> {
    let how = if hear {
        libc::SIG_UNBLOCK
    } else {
        libc::SIG_BLOCK
    };
    // SAFETY: A zeroed set is valid to write to, and every pointer is to a local or null.
    let error = unsafe {
        let mut child: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut child);
        libc::sigaddset(&mut child, libc::SIGCHLD);
        libc::pthread_sigmask(how, &child, ptr::null_mut())
    };
    match error {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}

impl Ready {
    pub fn nothing() -> Ready {
        // SAFETY: A zeroed set is an empty one.
        let read = unsafe { std::mem::zeroed() };
        Ready { read }
    }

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

    /// The soft and the hard limit, to hand them over.
    pub fn numbers(self) -> (u64, u64) {
        (self.0.rlim_cur, self.0.rlim_max)
    }

    pub fn from_numbers((rlim_cur, rlim_max): (u64, u64)) -> OpenFiles {
        OpenFiles(libc::rlimit { rlim_cur, rlim_max })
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

/// Whether the terminal gives a program whole lines (`ICANON`). `None`: the system does not say.
pub fn line_mode(terminal: &File) -> Option<bool> {
    let mut modes = MaybeUninit::<libc::termios>::uninit();
    // SAFETY: Only asks about an open descriptor, and writes to a local.
    check(unsafe { libc::tcgetattr(terminal.as_raw_fd(), modes.as_mut_ptr()) }).ok()?;
    // SAFETY: The call worked, so it wrote all of it.
    let modes = unsafe { modes.assume_init() };
    Some(modes.c_lflag & libc::ICANON != 0)
}

// ---- Becoming another binary ----

/// Which of the two processes this is after [`fork`].
pub enum Fork {
    Parent { child: u32 },
    Child,
}

/// Makes a copy of this process, with everything that it has open.
///
/// **The worker must never have a second thread.** The copy would not have it, and a lock that it
/// held, also one inside the system's library, would stay locked in the copy for ever.
pub fn fork() -> io::Result<Fork> {
    // SAFETY: This process has one thread, so the copy is whole, and may do anything.
    match check(unsafe { libc::fork() })? {
        0 => Ok(Fork::Child),
        child => Ok(Fork::Parent {
            child: child as u32,
        }),
    }
}

/// Ends this copy at once. Nothing of the process that it is a copy of is cleaned up.
pub fn leave() -> ! {
    // SAFETY: Only ends this process.
    unsafe { libc::_exit(0) }
}

/// Runs a binary in this process, which gets only what [`keep_on_exec`] kept. Comes back only when
/// that is not possible, and then nothing has changed. Not `Command::exec`, which changes how this
/// process takes signals also when it fails.
pub fn exec(binary: &Path, args: &[&str]) -> io::Error {
    let all = [binary.as_os_str()]
        .into_iter()
        .chain(args.iter().map(OsStr::new));
    let all: Result<Vec<_>, _> = all.map(|arg| CString::new(arg.as_bytes())).collect();
    let Ok(all) = all else {
        return io::ErrorKind::InvalidInput.into();
    };
    let mut args: Vec<_> = all.iter().map(|arg| arg.as_ptr()).collect();
    args.push(ptr::null());
    // SAFETY: Each is a C string that lives until the call is over, and the last one is null.
    unsafe { libc::execv(args[0], args.as_ptr()) };
    io::Error::last_os_error()
}

/// Whether a binary that this process becomes gets this descriptor.
pub fn keep_on_exec(fd: RawFd, keep: bool) {
    let flag = if keep { 0 } else { libc::FD_CLOEXEC };
    // SAFETY: Changes only a flag of a descriptor.
    unsafe { libc::fcntl(fd, libc::F_SETFD, flag) };
}

/// Takes a descriptor that the binary before this one kept open for it. Each only once, and never
/// one that this binary opened itself: those are not kept on `exec`.
pub fn take(fd: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: Only asks about a number. Nothing here has this descriptor, see above.
    unsafe {
        let flags = check(libc::fcntl(fd, libc::F_GETFD))?;
        if fd <= libc::STDERR_FILENO || flags & libc::FD_CLOEXEC != 0 {
            return Err(io::Error::other("a descriptor was not handed over"));
        }
        keep_on_exec(fd, false);
        Ok(OwnedFd::from_raw_fd(fd))
    }
}

/// Gives this child, or this process itself, a process group of its own.
pub fn lead_group(pid: u32) {
    // SAFETY: Changes only the group of one process. An error means that it has one already.
    unsafe { libc::setpgid(pid as pid_t, pid as pid_t) };
}

/// Ends a child that leads a group, with everything in the group, and collects it.
pub fn end_group(child: u32) {
    // SAFETY: The child is not collected yet, so the ID of the group is its own.
    unsafe { libc::kill(-(child as pid_t), libc::SIGKILL) };
    // By its own ID too: it can have left the group.
    end_child(child);
}

/// Ends a child that is not a program, and collects it.
pub fn end_child(pid: u32) {
    // SAFETY: It is not collected yet, so the ID is its own.
    unsafe { libc::kill(pid as pid_t, libc::SIGKILL) };
    wait_for(pid);
}

/// Waits until this child ended, and collects it.
pub fn wait_for(pid: u32) {
    // SAFETY: Only waits for one child.
    let wait = || check(unsafe { libc::waitpid(pid as pid_t, ptr::null_mut(), 0) });
    while wait().is_err_and(|e| e.kind() == io::ErrorKind::Interrupted) {}
}

/// Ends the parent of this process, and comes back when it is gone.
pub fn end_parent(pid: u32) {
    // SAFETY: While it is the parent, the ID is its own.
    while unsafe { libc::getppid() } == pid as pid_t {
        // SAFETY: As above.
        unsafe { libc::kill(pid as pid_t, libc::SIGKILL) };
        std::thread::sleep(Duration::from_millis(1));
    }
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

/// A number that the system gives a process once. `None`: it ended, or there is none. With the
/// process ID it names one process for ever, and it stays the same through `exec`. On Linux, it is
/// when the process started, in steps of 10 ms: an ID comes back only after all others, and never
/// within one step. On macOS, it is Apple's unique identifier of a process.
#[cfg(target_os = "linux")]
pub fn started(pid: u32) -> io::Result<Option<u64>> {
    match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => Ok(Stat::read(&stat).filter(|s| !s.ended).map(|s| s.started)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::ESRCH) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(target_os = "macos")]
pub fn started(pid: u32) -> io::Result<Option<u64>> {
    // Both, because the identifier alone is also there for one that ended and was not collected.
    // It comes last, so that it is never the one of a process whose state nobody looked at.
    let Some(short) = apple::info::<apple::Short>(pid)? else {
        return Ok(None);
    };
    if short.status == libc::SZOMB {
        return Ok(None);
    }
    Ok(apple::info::<apple::Unique>(pid)?.map(|unique| unique.id))
}

/// What macOS says about a process of any user. `PROC_PIDTBSDINFO` and `proc_name` say nothing
/// about one of another user, such as `top`, which runs as root.
///
/// The `libc` crate has neither struct. They are from Apple's `sys/proc_info.h` and
/// `sys/proc_info_private.h`, which says that the second one is API.
#[cfg(target_os = "macos")]
mod apple {
    use std::io;
    use std::mem::MaybeUninit;

    use libc::c_int;

    /// # Safety
    ///
    /// It must be what the system writes for `FLAVOR`, and every value must be valid.
    pub unsafe trait Info {
        const FLAVOR: c_int;
    }

    /// `proc_bsdshortinfo`.
    #[repr(C)]
    pub struct Short {
        _pid: u32,
        _parent: u32,
        _group: u32,
        pub status: u32,
        /// The name, which ends with a zero.
        pub name: [u8; 16],
        _flags: u32,
        _users: [u32; 6],
        _reserved: u32,
    }
    const _: () = assert!(size_of::<Short>() == 64);
    // SAFETY: As in Apple's header, and it has only numbers.
    unsafe impl Info for Short {
        const FLAVOR: c_int = libc::PROC_PIDT_SHORTBSDINFO;
    }

    /// `proc_uniqidentifierinfo`.
    #[repr(C)]
    pub struct Unique {
        _binary: [u8; 16],
        pub id: u64,
        _parent: u64,
        _versions: [i32; 2],
        _reserved: [u64; 2],
    }
    const _: () = assert!(size_of::<Unique>() == 56);
    // SAFETY: As in Apple's header, and it has only numbers.
    unsafe impl Info for Unique {
        /// `PROC_PIDUNIQIDENTIFIERINFO`.
        const FLAVOR: c_int = 17;
    }

    /// `None`: there is no such process.
    pub fn info<T: Info>(pid: u32) -> io::Result<Option<T>> {
        // One that ends is hidden while it waits until its output is read, and that can be long.
        // This finds it too. It still counts as running, as for `exit_of`.
        const ALSO_ENDING: u64 = 1;
        let mut info = MaybeUninit::<T>::zeroed();
        let size = size_of::<T>() as c_int;
        // SAFETY: Writes at most `size` bytes to a local, for which every value is valid.
        let (len, info) = unsafe {
            let to = info.as_mut_ptr().cast();
            let len = libc::proc_pidinfo(pid as c_int, T::FLAVOR, ALSO_ENDING, to, size);
            (len, info.assume_init())
        };
        if len == size {
            return Ok(Some(info));
        }
        match io::Error::last_os_error() {
            e if e.raw_os_error() == Some(libc::ESRCH) => Ok(None),
            e => Err(e),
        }
    }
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

/// What Linux says about a process.
#[cfg(target_os = "linux")]
struct Stat<'a> {
    name: &'a [u8],
    /// It is only there until its parent collects it.
    ended: bool,
    group: u32,
    session: u32,
    started: u64,
}

#[cfg(target_os = "linux")]
impl Stat<'_> {
    /// `pid (name) state parent group session …`, and the start is number 22. The name can have
    /// spaces and brackets.
    fn read(stat: &[u8]) -> Option<Stat<'_>> {
        let open = stat.iter().position(|b| *b == b'(')?;
        let close = stat.iter().rposition(|b| *b == b')')?;
        let after = std::str::from_utf8(&stat[close + 1..]).ok()?;
        let fields: Vec<_> = after.split_whitespace().collect();
        let number = |index: usize| fields.get(index)?.parse::<u64>().ok();
        Some(Stat {
            name: stat.get(open + 1..close)?,
            ended: matches!(*fields.first()?, "Z" | "X"),
            group: number(2)?.try_into().ok()?,
            session: number(3)?.try_into().ok()?,
            started: number(19)?,
        })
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
        let Some(stat) = Stat::read(&stat) else {
            continue;
        };
        if stat.session == session && !stat.ended {
            let (group, name) = (stat.group, OsString::from_vec(stat.name.to_vec()));
            let name = Text::from(name);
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
        // name. `proc_name` writes at most the length of the buffer.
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
        if name.is_empty()
            && let Ok(Some(short)) = apple::info::<apple::Short>(pid as u32)
        {
            // One of another user. This name has at most 15 bytes.
            name.extend(short.name.iter().take_while(|byte| **byte != 0));
        }
        let name = Text::from(OsString::from_vec(name));
        found.push(Process {
            pid: pid as u32,
            group,
            name,
        });
    }
    Ok(found)
}
