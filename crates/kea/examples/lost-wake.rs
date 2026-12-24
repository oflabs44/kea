//! Looks for a wake that the system loses: a signal comes while a process begins to wait for it,
//! and the process sleeps on with the signal pending. `lost-wake <mask|pipe> [seconds] [senders]`:
//!
//! - `mask`: the signal is blocked, except in `pselect`.
//! - `pipe`: it is unblocked just before `select`, and its handler writes to a pipe that `select`
//!   waits for. The worker does this.

#![allow(unsafe_code, reason = "it is about signals and processes")]

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::SeqCst};
use std::time::{Duration, Instant};

const SENDERS: usize = 256;
/// A wait that nothing ends takes so long, in ms.
const WAIT: u64 = 200;

/// In memory that all processes share.
#[repr(C)]
struct Sender {
    asked: AtomicU64,
    seen: AtomicU64,
    /// When the last signal was sent for sure, in ms.
    sent: AtomicU64,
}

static WAKE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn wake(_: libc::c_int) {
    // SAFETY: `write` may be called in a handler.
    unsafe { libc::write(WAKE.load(SeqCst), [0_u8].as_ptr().cast(), 1) };
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let number = |at: usize, usual: u64| args.get(at).map_or(usual, |n| n.parse().unwrap());
    let by_pipe = match args.get(1).map(String::as_str) {
        Some("mask") => false,
        Some("pipe") => true,
        _ => panic!("lost-wake <mask|pipe> [seconds] [senders]"),
    };
    let time = Duration::from_secs(number(2, 60));
    let count = (number(3, 4) as usize).clamp(1, SENDERS);

    let (mut out, into) = io::pipe().unwrap();
    for fd in [out.as_raw_fd(), into.as_raw_fd()] {
        // SAFETY: Changes the flags of an open descriptor.
        unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
    }
    WAKE.store(into.as_raw_fd(), SeqCst);
    let begin = Instant::now();
    let now = move || begin.elapsed().as_millis() as u64;

    // SAFETY: This process has one thread. The memory is zeroed and lives until the end, the
    // senders use only atomics, and every other pointer is to a local.
    unsafe {
        let shared = libc::mmap(
            ptr::null_mut(),
            size_of::<[Sender; SENDERS]>(),
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_ANON,
            -1,
            0,
        );
        assert_ne!(shared, libc::MAP_FAILED);
        let senders = &(&*shared.cast::<[Sender; SENDERS]>())[..count];

        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = wake as extern "C" fn(libc::c_int) as usize;
        libc::sigaction(libc::SIGCHLD, &action, ptr::null_mut());
        let mut child: libc::sigset_t = std::mem::zeroed();
        let mut others: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut child);
        libc::sigaddset(&mut child, libc::SIGCHLD);
        libc::pthread_sigmask(libc::SIG_BLOCK, &child, &mut others);
        libc::sigdelset(&mut others, libc::SIGCHLD);

        let parent = libc::getpid();
        let mut pids = Vec::new();
        for sender in senders {
            match libc::fork() {
                0 => send(sender, parent, now),
                pid => pids.push(pid),
            }
        }

        let (mut waits, mut lost) = (0_u64, 0_u64);
        while begin.elapsed() < time {
            for sender in senders {
                sender.seen.store(sender.asked.load(SeqCst), SeqCst);
            }
            waits += 1;
            let came = match by_pipe {
                true => {
                    libc::pthread_sigmask(libc::SIG_UNBLOCK, &child, ptr::null_mut());
                    let came = wait(out.as_raw_fd(), ptr::null());
                    libc::pthread_sigmask(libc::SIG_BLOCK, &child, ptr::null_mut());
                    came
                }
                false => wait(out.as_raw_fd(), &others),
            };
            while out.read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
            if came {
                continue;
            }
            let long_ago = now().saturating_sub(WAIT / 2);
            let waited = senders.iter().any(|sender| {
                let asked = sender.asked.load(SeqCst);
                let sent = sender.sent.load(SeqCst);
                asked != sender.seen.load(SeqCst) && sent > 0 && sent < long_ago
            });
            if waited {
                let mut pending: libc::sigset_t = std::mem::zeroed();
                libc::sigpending(&mut pending);
                let pending = libc::sigismember(&pending, libc::SIGCHLD) == 1;
                lost += 1;
                println!("lost after {waits} waits; the signal is pending: {pending}");
            }
        }
        for pid in pids {
            libc::kill(pid, libc::SIGKILL);
            libc::waitpid(pid, ptr::null_mut(), 0);
        }
        println!("{waits} waits, {lost} lost");
        io::stdout().flush().unwrap();
    }
}

/// Sends a signal each time that the last one was seen, for ever.
fn send(sender: &Sender, parent: libc::pid_t, now: impl Fn() -> u64) -> ! {
    loop {
        sender.sent.store(0, SeqCst);
        sender.asked.fetch_add(1, SeqCst);
        // SAFETY: The parent ends its senders before it ends. If it was killed, they end here.
        unsafe {
            if libc::getppid() != parent {
                libc::_exit(0);
            }
            libc::kill(parent, libc::SIGCHLD);
        }
        sender.sent.store(now().max(1), SeqCst);
        while sender.seen.load(SeqCst) != sender.asked.load(SeqCst) {
            // SAFETY: As above.
            unsafe {
                if libc::getppid() != parent {
                    libc::_exit(0);
                }
            }
            std::hint::spin_loop();
        }
    }
}

/// Whether something ended the wait before its time.
///
/// # Safety
///
/// `mask` is null or valid.
unsafe fn wait(fd: RawFd, mask: *const libc::sigset_t) -> bool {
    let time = libc::timespec {
        tv_sec: 0,
        tv_nsec: WAIT as libc::c_long * 1_000_000,
    };
    // SAFETY: Every other pointer is to a local, or null.
    unsafe {
        let mut read: libc::fd_set = std::mem::zeroed();
        libc::FD_SET(fd, &mut read);
        let none = ptr::null_mut();
        libc::pselect(fd + 1, &mut read, none, none, &time, mask) != 0
    }
}
