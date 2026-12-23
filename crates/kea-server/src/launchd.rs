//! Starts a process through launchd (macOS), so that it is in no group of an app. macOS can end
//! every process that an app ever started when the app is quit, and `setsid` does not leave that
//! group. Decision 4 has the evidence, and what Apple's manual says against this way.
//!
//! All that talks to launchd is here. The steps:
//!
//! 1. The one that starts writes a job file, and gives it to launchd (`bootstrap`).
//! 2. launchd runs [`start_job`], in a group of its own. It starts the real process, empties the
//!    job file, and ends. So nothing of the job runs when macOS ends the jobs of an app.
//! 3. The one that starts sees that, takes the job off launchd's list (`bootout`), and removes the
//!    job file.
//!
//! So each job that launchd can still have is a file in [`JOBS`], with the label as its name. When
//! the one that starts was killed, the next server does its last step ([`tidy`]).
//!
//! Two locks say what runs, because launchd's output is no interface (`launchctl(1)`), and only its
//! exit status counts here. [`start_job`] locks the job file until it has ended. The real process
//! has its error file locked for its whole life, because that is its error output.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use tokio::time::{sleep, timeout};

use crate::launch::{self, Launch, Started};
use crate::sys;

/// The folder of the job files, in the folder of the profile. Only the user can open it.
const JOBS: &str = "jobs";
/// After the label, in the name of a job file.
const PLIST: &str = ".plist";
/// The command of `kea` that is [`start_job`].
pub const START_JOB: &str = "start-job";
/// Before the names of the variables for the real process. launchd adds some of its own, and these
/// are told apart by it.
const GIVEN: &str = "KEA_JOB_";

/// How long launchd has to run the job. It takes some ms.
const RUNS: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(5);
/// How often it is asked to forget a job, with [`FORGETS`] between.
const TRIES: usize = 20;
const FORGETS: Duration = Duration::from_millis(50);

/// The jobs of a user who is logged in at the screen.
fn domain() -> String {
    format!("gui/{}", sys::user())
}

/// Whether there is such a user. An error: nobody knows.
pub async fn has_screen() -> Result<bool, String> {
    let asked = launch::output(launchctl(&["print", &domain()])).await;
    let asked = asked.map_err(|e| format!("cannot ask launchd: {e}"))?;
    Ok(asked.status.success())
}

fn launchctl(args: &[&str]) -> Command {
    let mut command = Command::new("launchctl");
    command.args(args);
    command
}

/// It does not listen yet when this is done.
pub async fn start(launch: Launch<'_>) -> Result<Started, String> {
    let label = launch.label();
    let jobs = launch.folder.join(JOBS);
    let path = jobs.join(format!("{label}{PLIST}"));
    let text = job(&label, &path, &launch)?;
    let cannot = |e| format!("cannot make {}: {e}", path.display());
    // So that an old one says nothing about this start.
    let _ = fs::remove_file(&launch.errors);
    (DirBuilder::new().recursive(true).mode(0o700))
        .create(&jobs)
        .map_err(cannot)?;
    let mut file = new_file(&path).map_err(cannot)?;
    file.write_all(text.as_bytes()).map_err(cannot)?;

    let mut bootstrap = launchctl(&["bootstrap", &domain()]);
    bootstrap.arg(&path);
    let taken = match launch::output(bootstrap).await {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let why = String::from_utf8_lossy(&out.stderr);
            Err(format!("launchd cannot start it: {}", why.trim()))
        }
        Err(e) => Err(format!("cannot run launchctl: {e}")),
    };
    let patience = match taken {
        Ok(()) => RUNS,
        // launchd can have it all the same.
        Err(_) => Duration::ZERO,
    };
    let ran = take_off(&label, &path, &file, patience).await;
    taken?;
    match (File::open(&launch.errors), ran) {
        (Ok(errors), _) => Ok(Started::Job(errors)),
        (Err(_), true) => Err(format!("cannot write {}", launch.errors.display())),
        (Err(_), false) => Err(format!(
            "launchd took the job, and did not run it in {} seconds",
            RUNS.as_secs()
        )),
    }
}

/// Waits until [`start_job`] is done and its process is gone. Then this has the lock.
async fn has_ended(file: &File) {
    while !file.metadata().is_ok_and(|file| file.len() == 0) || file.try_lock().is_err() {
        sleep(PAUSE).await;
    }
}

/// The jobs whose start was not finished, by their label. For a server that has the lock of the
/// profile, and before it starts a worker.
pub fn left(folder: &Path, profile: &str) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(folder.join(JOBS)) else {
        return Vec::new();
    };
    let ours = launch::labels(profile);
    let job = |entry: io::Result<fs::DirEntry>| {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok()?;
        let label = name.strip_suffix(PLIST)?;
        let is_ours = label.starts_with(&ours);
        is_ours.then(|| (label.to_owned(), entry.path()))
    };
    entries.filter_map(job).collect()
}

/// Takes them off launchd's list. One can be the job of this server, which is just ending.
pub async fn tidy(left: Vec<(String, PathBuf)>) {
    for (label, path) in left {
        if let Ok(file) = File::open(&path) {
            take_off(&label, &path, &file, RUNS).await;
        }
    }
}

/// Takes a job off launchd's list when it has ended, and says if it ran. One that did not run in
/// this time goes too: while we have the lock, it cannot start anything. One that still runs stays
/// for the next server.
async fn take_off(label: &str, path: &Path, file: &File, patience: Duration) -> bool {
    let ran = timeout(patience, has_ended(file)).await.is_ok();
    if ran || file.try_lock().is_ok() {
        // Whoever starts something waits for this too.
        let _ = timeout(launch::MANAGER, forget(label, path)).await;
    }
    ran
}

/// When it fails, the file stays, and the next server tries again. Until then, an ended job is in
/// nobody's way: each start has its own label.
///
/// `bootout` of a job that is not there is only an error. So its exit status does not count, and
/// the one of `print` says if the job is gone.
async fn forget(label: &str, path: &Path) {
    let service = format!("{}/{label}", domain());
    for _ in 0..TRIES {
        let _ = launch::output(launchctl(&["bootout", &service])).await;
        let asked = launch::output(launchctl(&["print", &service])).await;
        if asked.is_ok_and(|out| !out.status.success()) {
            let _ = fs::remove_file(path);
            return;
        }
        sleep(FORGETS).await;
    }
}

/// Waits until nobody has the lock on the error file.
pub async fn is_over(errors: File) {
    while errors.try_lock().is_err() {
        sleep(PAUSE).await;
    }
}

/// Only the user can read it, and it was not there.
fn new_file(path: &Path) -> io::Result<File> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        Ok(()) | Err(_) => {}
    }
    let mut open = OpenOptions::new();
    open.write(true).create_new(true).mode(0o600).open(path)
}

/// The job file. `launchd.plist(5)` has the keys.
fn job(label: &str, path: &Path, launch: &Launch) -> Result<String, String> {
    let before: [&OsStr; 4] = [
        launch.binary,
        START_JOB.as_ref(),
        path.as_ref(),
        launch.errors.as_ref(),
    ];
    let args = before.iter().chain([&launch.binary]).chain(launch.args);
    let args: Vec<_> = args.map(|arg| string(arg)).collect::<Result<_, _>>()?;
    let mut variables = String::new();
    for (name, value) in launch.given() {
        let value = string(&value).map_err(|why| format!("{name}: {why}"))?;
        variables += &format!("<key>{GIVEN}{name}</key>{value}\n");
    }
    let (label, args) = (string(label.as_ref())?, args.join("\n"));
    // - `AbandonProcessGroup`: launchd does not kill what is left of the job's process group.
    // - `ProcessType`: without it, launchd limits the processor and disk time of the job, and that
    //   could reach the programs in the panes.
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
<key>Label</key>{label}
<key>ProgramArguments</key>
<array>
{args}
</array>
<key>EnvironmentVariables</key>
<dict>
{variables}</dict>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><false/>
<key>AbandonProcessGroup</key><true/>
<key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#
    ))
}

/// As XML. Not each text can be in it.
fn string(text: &OsStr) -> Result<String, String> {
    let cannot = || format!("launchd cannot get this text: {text:?}");
    let mut xml = "<string>".to_owned();
    for c in text.to_str().ok_or_else(cannot)?.chars() {
        match c {
            '&' => xml += "&amp;",
            '<' => xml += "&lt;",
            '>' => xml += "&gt;",
            // As it is, a reader of XML takes it for a new line.
            '\r' => xml += "&#13;",
            '\t' | '\n' => xml.push(c),
            '\0'..='\x1f' | '\u{fffe}' | '\u{ffff}' => return Err(cannot()),
            _ => xml.push(c),
        }
    }
    Ok(xml + "</string>")
}

/// What launchd runs: `kea start-job <job file> <error file> <program> <arguments>`. It starts the
/// program in a session of its own, with only the variables that were given, and ends.
pub fn start_job(args: &[OsString]) -> io::Result<()> {
    let [job, errors, program, args @ ..] = args else {
        return Err(io::Error::other("only Kea itself uses this"));
    };
    // Until the end of this process.
    let held = OpenOptions::new().write(true).open(job)?;
    held.lock()?;
    let started = start_program(errors.as_ref(), program, args);
    // From now on, the one that waits looks at the lock.
    held.set_len(0)?;
    started
}

fn start_program(errors: &Path, program: &OsStr, args: &[OsString]) -> io::Result<()> {
    // A new file, because an old process can still have the lock on the one before.
    let mut errors = new_file(errors)?;
    errors.lock()?;
    let given = env::vars_os().filter_map(|(name, value)| {
        let name = name.as_bytes().strip_prefix(GIVEN.as_bytes())?;
        Some((OsString::from_vec(name.to_vec()), value))
    });
    let mut command = launch::detached(program, args, given, errors.try_clone()?);
    if let Err(e) = command.spawn() {
        writeln!(errors, "cannot run {}: {e}", program.display())?;
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_xml_or_refused() {
        let odd = "/Users/Zoë & Co/<a> \"b\" 'c'/\r${A}\n~";
        let xml = "<string>/Users/Zoë &amp; Co/&lt;a&gt; \"b\" 'c'/&#13;${A}\n~</string>";
        assert_eq!(string(odd.as_ref()).unwrap(), xml);
        for bad in [&b"caf\xe9"[..], b"a\x01b"] {
            assert!(string(OsStr::from_bytes(bad)).is_err());
        }
    }
}
