use std::ffi::{CStr, OsString};
use std::io;
use std::net::{IpAddr, UdpSocket};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

/// A moment on that clock, for whoever has another one.
pub fn seconds_since_1970(time: Time) -> u64 {
    let ago = Duration::from_millis(now().0.saturating_sub(time.0));
    let then = SystemTime::now() - ago;
    then.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// How long one thread has used a processor, for another thread to ask.
pub struct ThreadClock {
    #[cfg(target_os = "linux")]
    clock: libc::clockid_t,
    #[cfg(target_os = "macos")]
    port: libc::mach_port_t,
}

impl ThreadClock {
    #[cfg(target_os = "linux")]
    pub fn of_this_thread() -> io::Result<ThreadClock> {
        let mut clock = 0;
        // SAFETY: This thread runs, and it writes to a local.
        match unsafe { libc::pthread_getcpuclockid(libc::pthread_self(), &mut clock) } {
            0 => Ok(ThreadClock { clock }),
            code => Err(io::Error::from_raw_os_error(code)),
        }
    }

    #[cfg(target_os = "macos")]
    pub fn of_this_thread() -> io::Result<ThreadClock> {
        // SAFETY: This thread runs. The port is the one that the thread library has itself, so
        // nobody gives it back.
        let port = unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) };
        Ok(ThreadClock { port })
    }

    /// Zero when the thread has ended.
    #[cfg(target_os = "linux")]
    pub fn busy(&self) -> Duration {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: Writes to a local. The clock of a thread that is gone gives an error.
        unsafe { libc::clock_gettime(self.clock, &mut time) };
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    }

    /// Zero when the thread has ended.
    #[cfg(target_os = "macos")]
    pub fn busy(&self) -> Duration {
        // SAFETY: It is plain data for which zeros are valid.
        let mut info: libc::thread_basic_info = unsafe { std::mem::zeroed() };
        let mut count = libc::THREAD_BASIC_INFO_COUNT;
        // SAFETY: Writes to locals, at most as much as `count` says, which is the size of `info`.
        // The port of a thread that is gone gives an error.
        unsafe {
            libc::thread_info(
                self.port,
                libc::THREAD_BASIC_INFO as libc::thread_flavor_t,
                (&raw mut info).cast(),
                &mut count,
            )
        };
        let time = |time: libc::time_value_t| {
            Duration::from_secs(time.seconds as u64)
                + Duration::from_micros(time.microseconds as u64)
        };
        time(info.user_time) + time(info.system_time)
    }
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

/// The leader of the session that a process is in.
pub fn session_of(process: u32) -> Option<u32> {
    let process = i32::try_from(process).ok().filter(|process| *process > 0)?;
    // SAFETY: It only asks about a process. One that is gone is an error.
    u32::try_from(unsafe { libc::getsid(process) }).ok()
}

/// What the system knows of a process.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Process {
    pub parent: u32,
    /// In ms, on the clock of [`starts_now`]. With it, a number that the system gave away again is another process.
    pub started: u64,
}

/// `None`: it is gone.
#[cfg(target_os = "linux")]
pub fn process(id: u32) -> Option<Process> {
    let stat = std::fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
    // The name before this can have spaces and brackets.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let parent = fields.nth(1)?.parse().ok()?;
    let ticks: u64 = fields.nth(17)?.parse().ok()?;
    // SAFETY: It takes a number, and only asks.
    let in_a_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
    let started = ticks * 1000 / in_a_second.max(1);
    Some(Process { parent, started })
}

#[cfg(target_os = "macos")]
pub fn process(id: u32) -> Option<Process> {
    // SAFETY: It is plain data for which zeros are valid.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    let id = i32::try_from(id).ok()?;
    // SAFETY: Writes to a local, at most as much as `size` says.
    let got =
        unsafe { libc::proc_pidinfo(id, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (got == size).then_some(Process {
        parent: info.pbi_ppid,
        started: info.pbi_start_tvsec * 1000 + info.pbi_start_tvusec / 1000,
    })
}

/// The folder that a process is in.
#[cfg(target_os = "linux")]
pub fn folder_of(process: u32) -> Option<OsString> {
    let folder = std::fs::read_link(format!("/proc/{process}/cwd")).ok()?;
    Some(folder.into_os_string())
}

#[cfg(target_os = "macos")]
pub fn folder_of(process: u32) -> Option<OsString> {
    // SAFETY: It is plain data for which zeros are valid.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_vnodepathinfo>() as i32;
    let id = i32::try_from(process).ok()?;
    let to = (&raw mut info).cast();
    // SAFETY: Writes to a local, at most as much as `size` says.
    let got = unsafe { libc::proc_pidinfo(id, libc::PROC_PIDVNODEPATHINFO, 0, to, size) };
    let path = info.pvi_cdir.vip_path.as_flattened().iter();
    let path: Vec<_> = path.map(|c| *c as u8).take_while(|c| *c != 0).collect();
    (got == size && !path.is_empty()).then(|| OsString::from_vec(path))
}

/// What a process was started with, each word whole. Empty: nobody knows.
pub fn args_of(process: u32) -> Vec<String> {
    started_with(process).0
}

/// A variable of the environment that a process was started with.
pub fn variable_of(process: u32, name: &str) -> Option<String> {
    let value = |one: String| Some(one.strip_prefix(name)?.strip_prefix('=')?.to_owned());
    started_with(process).1.into_iter().find_map(value)
}

/// The words and the environment that a process was started with.
fn started_with(process: u32) -> (Vec<String>, Vec<String>) {
    let words = |bytes: &[u8]| {
        let all = bytes.split(|byte| *byte == 0);
        all.map(|word| String::from_utf8_lossy(word).into_owned())
            .collect::<Vec<_>>()
    };
    #[cfg(target_os = "linux")]
    {
        let read = |name| {
            let all = std::fs::read(format!("/proc/{process}/{name}")).unwrap_or_default();
            // It has none for a moment while it starts.
            all.strip_suffix(b"\0").map_or_else(Vec::new, words)
        };
        (read("cmdline"), read("environ"))
    }
    #[cfg(target_os = "macos")]
    {
        // The most that a process can have, `ARG_MAX`.
        let mut all = vec![0u8; 1 << 20];
        let mut size = all.len();
        let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, process as i32];
        let to = all.as_mut_ptr().cast();
        // SAFETY: Reads the name, and writes to `all`, at most as much as `size` says.
        let done =
            unsafe { libc::sysctl(name.as_mut_ptr(), 3, to, &mut size, std::ptr::null_mut(), 0) };
        all.truncate(size);
        // Their number, the path of the program, zeros, the words, and then the environment.
        let Some((count, rest)) = all.split_first_chunk().filter(|_| done == 0) else {
            return Default::default();
        };
        let path = rest.iter().position(|byte| *byte == 0).unwrap_or(0);
        let rest = &rest[path..];
        let zeros = rest.iter().take_while(|byte| **byte == 0).count();
        let mut args = words(&rest[zeros..]);
        let count = i32::from_ne_bytes(*count).max(0) as usize;
        let environment = args.split_off(count.min(args.len()));
        (args, environment)
    }
}

/// What [`Process::started`] would be for one that starts now.
pub fn starts_now() -> u64 {
    match cfg!(target_os = "linux") {
        true => now().0,
        false => ms_since_1970(),
    }
}

/// The next moment at which a clock here shows this time, in seconds since 1970. `now` is one too.
pub fn next_at(hour: u8, minute: u8, now: u64) -> Option<u64> {
    let now = libc::time_t::try_from(now).ok()?;
    // SAFETY: It is plain data for which zeros are valid.
    let mut day: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: Reads one local, and writes to another one.
    if unsafe { libc::localtime_r(&now, &mut day) }.is_null() {
        return None;
    }
    let at = |days| {
        let mut day = day;
        day.tm_mday += days;
        (day.tm_hour, day.tm_min, day.tm_sec) = (hour.into(), minute.into(), 0);
        // The system finds out whether it is summer time then.
        day.tm_isdst = -1;
        // SAFETY: It reads and writes only the local.
        unsafe { libc::mktime(&mut day) }
    };
    let next = [0, 1].map(at).into_iter().find(|at| *at > now)?;
    u64::try_from(next).ok()
}

/// The name of the time zone here, such as `Europe/Berlin`. `None`: nobody says it, and most programs take UTC then.
pub fn time_zone() -> Option<String> {
    // A `:` leads to a file, and is no name.
    let is_name = |zone: &String| !zone.is_empty() && !zone.starts_with(':');
    std::env::var("TZ").ok().filter(is_name).or_else(|| {
        let file = std::fs::read_link("/etc/localtime").ok()?;
        let (_, zone) = file.to_str()?.split_once("/zoneinfo/")?;
        Some(zone.to_owned())
    })
}

fn ms_since_1970() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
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

/// The process that starts, and all that it starts, leaves no picture of its memory when it crashes. With 1,
/// Linux also asks no program to take one (core(5)); a 0 is only for files.
pub fn leave_no_core(command: &mut Command) {
    let limit = libc::rlimit {
        rlim_cur: 1,
        rlim_max: 1,
    };
    // SAFETY: It reads only `limit`, and may be called between fork and exec.
    let set = move || match unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    };
    // SAFETY: `set` only calls `setrlimit`.
    unsafe { command.pre_exec(set) };
}

fn setsid() -> i32 {
    // SAFETY: It takes nothing, and changes only this process.
    unsafe { libc::setsid() }
}

/// Lets this thread work only when no other one has something to do. On Linux, those that it starts get this
/// from it. On macOS they do not (`sys/qos.h`), so each one says it itself.
pub fn be_nice() {
    // An error only means that it stays as it was.
    #[cfg(target_os = "linux")]
    // SAFETY: It takes numbers. On Linux, 0 is this thread alone, and new threads get it from it.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
    #[cfg(target_os = "macos")]
    // SAFETY: It changes only the class of this thread.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// Gives the memory that nobody uses any more back to the system. The one of glibc keeps what a thread had,
/// and each search has new threads.
pub fn give_memory_back() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: It takes a number, and changes nothing that anybody uses.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// The own addresses that a connection to the internet would have now: they change with the network, and a VPN that
/// takes everything changes them too. Nothing is sent: a UDP socket only looks up the way. Both addresses that it asks
/// for are kept free for documents.
pub fn network() -> [Option<IpAddr>; 2] {
    [("0.0.0.0:0", "192.0.2.1:9"), ("[::]:0", "[2001:db8::1]:9")].map(|(own, other)| {
        let socket = UdpSocket::bind(own).ok()?;
        socket.connect(other).ok()?;
        Some(socket.local_addr().ok()?.ip())
    })
}

/// The name of this machine, without what comes after its first dot.
pub fn host_name() -> String {
    let mut name = [0u8; 256];
    // SAFETY: it writes at most the given bytes into the buffer.
    let done = unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len() - 1) };
    let end = name.iter().position(|b| *b == 0).filter(|_| done == 0);
    let name = String::from_utf8_lossy(&name[..end.unwrap_or(0)]);
    name.split('.').next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod args_tests {
    use super::*;

    /// The program of the test below.
    #[test]
    fn sleeps_when_asked() {
        if std::env::var_os("KEA_TEST_SLEEPS").is_some() {
            std::thread::sleep(Duration::from_secs(1000));
        }
    }

    #[test]
    fn the_words_of_a_process_stay_whole() {
        // Not a program of Apple, such as `sleep`: macOS hides the environment of those.
        let program = std::env::current_exe().unwrap();
        let mut sleeps = Command::new(&program)
            .args(["--exact", "sys::args_tests::sleeps_when_asked"])
            .env("KEA_TEST_SLEEPS", "a=b:c")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        let mut args = args_of(sleeps.id());
        let mut one = variable_of(sleeps.id(), "KEA_TEST_SLEEPS");
        // A process that just began can have its words before its variables.
        while (args.is_empty() || one.is_none()) && std::time::Instant::now() < until {
            args = args_of(sleeps.id());
            one = variable_of(sleeps.id(), "KEA_TEST_SLEEPS");
        }
        sleeps.kill().unwrap();
        sleeps.wait().unwrap();
        let program = program.to_string_lossy();
        let name = "sys::args_tests::sleeps_when_asked";
        assert_eq!(args, [&program, "--exact", name]);
        assert_eq!(one.as_deref(), Some("a=b:c"));
        let own: Vec<_> = std::env::args().collect();
        assert_eq!(args_of(std::process::id()), own);
    }
}
