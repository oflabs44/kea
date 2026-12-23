use std::io;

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
