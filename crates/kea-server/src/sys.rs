use std::ffi::{CStr, OsString};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

use kea_protocol::worker::Time;

/// How many files this process can have open at the same time.
pub fn most_open_files() -> io::Result<u64> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: Writes only to `limit`, which lives until the call is done.
    match unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } {
        0 => Ok(limit.rlim_cur),
        _ => Err(io::Error::last_os_error()),
    }
}

/// No program that this process starts gets a descriptor that this process got, such as a lock or
/// a pipe of the shell that started it. What Rust opens later is already so.
pub fn keep_descriptors_from_children() -> io::Result<()> {
    let open: Vec<i32> = std::fs::read_dir("/dev/fd")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd > 2)
        .collect();
    for fd in open {
        // SAFETY: Changes only a flag of a descriptor. One that is closed by now, as the one of
        // the folder is, gives an error and nothing else.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    Ok(())
}

pub fn user() -> u32 {
    // SAFETY: It takes nothing, and cannot fail.
    unsafe { libc::getuid() }
}

/// The clock of the worker's protocol, as `now` in the worker has it.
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

/// How long this thread has used a processor. A busy machine does not make it longer.
pub fn busy() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: Writes to a local. It cannot fail: both systems have the clock.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// The shell in the user's record.
pub fn login_shell() -> Option<OsString> {
    // SAFETY: `passwd` is plain data for which zeros are valid.
    let mut record: libc::passwd = unsafe { std::mem::zeroed() };
    let mut texts = vec![0; 16 << 10];
    let mut found = std::ptr::null_mut();
    // SAFETY: Each pointer is to memory that lives until the end of this function, and the length
    // is the one of `texts`.
    let done = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut record,
            texts.as_mut_ptr(),
            texts.len(),
            &mut found,
        )
    };
    if done != 0 || found.is_null() || record.pw_shell.is_null() {
        return None;
    }
    // SAFETY: The system found the record, so its texts are in `texts` and end with a zero.
    let shell = unsafe { CStr::from_ptr(record.pw_shell) }.to_bytes();
    (!shell.is_empty()).then(|| OsString::from_vec(shell.to_vec()))
}

/// The process that starts leads a session of its own, so nothing that ends the group or the
/// terminal of this one reaches it.
pub fn lead_a_session(command: &mut Command) {
    let lead = || match setsid() {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    };
    // SAFETY: `lead` only calls `setsid`, which may be called between fork and exec.
    unsafe { command.pre_exec(lead) };
}

fn setsid() -> i32 {
    // SAFETY: It takes nothing, and changes only this process.
    unsafe { libc::setsid() }
}
