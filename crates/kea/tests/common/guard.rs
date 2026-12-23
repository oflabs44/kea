//! Ends what a test started, whatever becomes of the test.

use std::io::ErrorKind;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

/// Waits until its input ends, which also happens when the process of the tests is killed. Then it
/// ends each worker with its programs, also those that ignore a hang-up, and all else that has the
/// mark in its arguments. Again until nothing is found: a program that starts others all the time
/// can win a round.
const SCRIPT: &str = r#"
trap '' HUP INT TERM
cat > /dev/null
[ -z "$UNITS" ] || systemctl --user kill --signal=KILL "$UNITS"
rounds=0
while [ $rounds -lt 50 ]; do
    rounds=$((rounds + 1))
    for worker in $(pgrep -f "worker --state $MARK"); do
        kill -s STOP $worker
        for program in $(pgrep -P $worker); do kill -s KILL -- -$program; done
    done
    pkill -KILL -f "$MARK" || break
done
"#;

/// A process of its own, because nothing of a killed one runs any more.
pub struct Guard(Child);

impl Guard {
    /// `mark`: a pattern for what only the processes of this test have in their arguments. `units`:
    /// a pattern for the services of its workers, or nothing.
    pub fn new(mark: &str, units: &str) -> Guard {
        let mut guard = Command::new("sh");
        // Not in its arguments, or it would find itself. And in a group of its own, because Ctrl+C
        // goes to the whole group of the tests.
        guard.args(["-c", SCRIPT]).process_group(0);
        guard.env("MARK", mark).env("UNITS", units);
        guard.stdin(Stdio::piped()).stdout(Stdio::null());
        Guard(guard.stderr(Stdio::null()).spawn().unwrap())
    }

    /// Ends all now, and waits until it is done.
    pub fn end(&mut self) {
        drop(self.0.stdin.take());
        while let Err(e) = self.0.wait() {
            assert_eq!(e.kind(), ErrorKind::Interrupted);
        }
    }
}
