//! Ends what a test started, whatever becomes of the test.

use std::io::{ErrorKind, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Waits until its input ends, which also happens when the process of the tests is killed. Then it
/// ends each worker with its programs, also those that ignore a hang-up, and all else that is of the
/// test by its arguments. Again until nothing is found: a program that starts others all the time
/// can win a round. Then no job of launchd runs any more, and it takes those off the list that a
/// killed server left.
///
/// When the tests were killed, it looks for [`RUN`] too, where the system shows the environment of
/// a process (Linux). A worker that was updated has no path in its arguments any more.
const SCRIPT: &str = r#"
trap '' HUP INT TERM
said=$(cat)
[ -z "$UNITS" ] || systemctl --user kill --signal=KILL "$UNITS"
rounds=0
while [ $rounds -lt 50 ]; do
    rounds=$((rounds + 1))
    for worker in $(pgrep -f "worker --state $MARK"); do
        kill -s STOP $worker
        for program in $(pgrep -P $worker); do kill -s KILL -- -$program; done
    done
    pkill -KILL -f "$ALL" || break
done
for job in "$JOBS"/*.plist; do
    [ -e "$job" ] || continue
    label=${job##*/}
    launchctl bootout "gui/$(id -u)/${label%.plist}"
done
[ "$said" = done ] && exit
rounds=0
while [ $rounds -lt 50 ]; do
    rounds=$((rounds + 1))
    # Its exit code only says that it may not read all of them.
    left=$(grep -lzsx "KEA_TEST_RUN=$TESTS" /proc/[0-9]*/environ)
    [ -n "$left" ] || break
    for file in $left; do
        process=${file#/proc/}
        kill -s KILL ${process%/environ}
    done
done
"#;

/// A variable that says which run of the tests a process is from, with the value of [`run`].
#[allow(dead_code, reason = "not all tests need it")]
pub const RUN: &str = "KEA_TEST_RUN";

pub fn run() -> String {
    std::process::id().to_string()
}

/// A process of its own, because nothing of a killed one runs any more.
pub struct Guard(Child);

impl Guard {
    /// `mark`: a pattern for what only the processes of this test have in their arguments. `profile`:
    /// one that only this test uses, or nothing. A server that a command started has only that.
    /// `units`: a pattern for the services of its workers, or nothing. `jobs`: the folder of the job
    /// files for launchd, or nothing.
    pub fn new(mark: &str, profile: Option<&str>, units: &str, jobs: &Path) -> Guard {
        let all = match profile {
            Some(profile) => format!("{mark}|--profile {profile}( |$)"),
            None => mark.to_owned(),
        };
        let mut guard = Command::new("sh");
        // Not in its arguments, or it would find itself. And in a group of its own, because Ctrl+C
        // goes to the whole group of the tests.
        guard.args(["-c", SCRIPT]).process_group(0);
        guard
            .env("MARK", mark)
            .env("ALL", all)
            .env("UNITS", units)
            .env("JOBS", jobs);
        guard.env("TESTS", run());
        guard.stdin(Stdio::piped()).stdout(Stdio::null());
        // On macOS, a pipe that another thread makes at this moment is not close-on-exec yet. That
        // thread would wait for the end of the guard, and the guard for the end of the tests.
        #[expect(unsafe_code, reason = "only the child itself can leave them")]
        // SAFETY: `fcntl` may run between fork and exec, and it changes only the files of the child.
        unsafe {
            guard.pre_exec(|| {
                for file in 3..1024 {
                    libc::fcntl(file, libc::F_SETFD, libc::FD_CLOEXEC);
                }
                Ok(())
            });
        }
        Guard(guard.stderr(Stdio::null()).spawn().unwrap())
    }

    /// Ends all of this test now, and waits until it is done.
    pub fn end(&mut self) {
        if let Some(mut input) = self.0.stdin.take() {
            // Other tests of this run go on.
            let _ = input.write_all(b"done");
        }
        while let Err(e) = self.0.wait() {
            assert_eq!(e.kind(), ErrorKind::Interrupted);
        }
    }
}
