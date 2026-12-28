//! The environment of the user's login shell, for every program. The server's own is the one of a
//! service, and the one of whoever asks can have what is meant only for them. Adapted from Kea v1
//! (`src/login_env.rs`, see `NOTICE.md`). It can hold secrets, so nothing here logs a value or puts
//! one in an error.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::text::{Environment, Text};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use crate::{Begun, More, environment, sys};

/// So long may the first read take, because programs wait for it: startup files can take their time,
/// or wait for an answer that never comes.
const LIMIT: Duration = Duration::from_secs(5);
/// For tests: a shorter [`LIMIT`], in milliseconds, and all that is counted in it is shorter too. It
/// can never make it longer.
const SHORTER: &str = "KEA_LOGIN_LIMIT";
/// How many times the [`LIMIT`] a later read may take: 3 minutes. Nobody waits for it. A busy machine
/// is why the first one can fail, or a password manager that waits for a yes of the person.
const AGAIN: u32 = 36;
/// How many times the [`LIMIT`] a program that is not found waits for a later read: 20 seconds. So the call of a plugin
/// (30 seconds) can still answer.
const FINDS: u32 = 4;
/// The pause after each failure, in the same unit: 5 seconds, because most trouble is short, then 30
/// seconds, and then always 5 minutes. So a shell that always hangs runs for less than half of the time.
const PAUSES: [u32; 3] = [1, 6, 60];
/// Far more than the system lets a program have.
const MOST: usize = 8 << 20;
/// Around the variables in the shell's output, so that what the startup files print does not mix
/// with them. The end too: a daemon that they start can keep the output open.
const BEGIN: &str = "__KEA_LOGIN_BEGIN__";
const END: &str = "__KEA_LOGIN_END__";
/// What the login shell runs. A plain `sh` does it, because startup files can change what the login
/// shell prints (`set -x`) and what a word means there. Both markers are in two parts, so that a
/// shell that prints this does not print them. No end when the variables are too large for a program.
const PRINT: &str = "/bin/sh -c 'printf %s%s __KEA_LOGIN_ BEGIN__; /usr/bin/env -0 && \
                     printf %s%s __KEA_LOGIN_ END__'";
/// Becomes the login shell, and leaves a process beside it that kills all of its group when the
/// input ends: when the server gives up, and also when somebody kills the server. A line says that
/// all is well. An interactive shell ignores some signals that would end this process, so it must
/// too, or a signal to the group would leave the shell alone. It ignores them from before it exists:
/// a signal between the fork and a `trap` of its own ended it, and the shell stayed for ever.
pub const WATCHED: &str = "exec 3<&0 </dev/null
trap '' HUP INT QUIT TERM
{ read -r said || kill -s KILL 0; } <&3 3<&- >/dev/null &
trap - HUP INT QUIT TERM
exec \"$0\" \"$@\" 3<&-";
/// They describe the shell itself, and not the user's environment.
const SKIP: [&[u8]; 4] = [b"PWD", b"OLDPWD", b"SHLVL", b"_"];
/// What a login starts with. The server can have the one of a project that somebody was in.
const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin:/sbin";

/// It is read when the server starts, and a good one is kept. After a failure, a program that starts
/// lets it be read again, and does not wait for that.
pub struct Login {
    pub home: PathBuf,
    pub begun: Begun,
    more: More,
    limit: Duration,
    state: watch::Sender<State>,
}

/// Changes only in [`State::begin`] and [`State::end`].
#[derive(Default)]
pub enum State {
    #[default]
    NotRead,
    /// For the first time. Programs wait for it.
    Reading,
    Good(Arc<Environment>),
    Failed(Failure),
    /// A later read runs, or waits for the end of the pause.
    Again(Failure),
}

pub struct Failure {
    pub why: String,
    /// How many reads failed until now.
    count: usize,
    /// The next read does not begin before this.
    next: Instant,
}

/// When a read begins, and how long it may take.
struct Plan {
    begin: Instant,
    limit: Duration,
}

impl State {
    /// Gives what to do when there is a read to begin.
    fn begin(&mut self, limit: Duration) -> Option<Plan> {
        let (state, plan) = match std::mem::take(self) {
            State::NotRead => {
                let begin = Instant::now();
                (State::Reading, Some(Plan { begin, limit }))
            }
            State::Failed(failure) => {
                let (begin, limit) = (failure.next, limit * AGAIN);
                (State::Again(failure), Some(Plan { begin, limit }))
            }
            state @ (State::Reading | State::Good(_) | State::Again(_)) => (state, None),
        };
        *self = state;
        plan
    }

    /// Takes the result of the read that runs.
    fn end(&mut self, result: Result<Environment, String>, limit: Duration) {
        let before = match self {
            State::Again(failure) => failure.count,
            State::NotRead | State::Reading | State::Good(_) | State::Failed(_) => 0,
        };
        *self = match result {
            Ok(login) => State::Good(Arc::new(login)),
            Err(why) => State::Failed(Failure {
                why,
                count: before + 1,
                next: Instant::now() + limit * PAUSES[before.min(PAUSES.len() - 1)],
            }),
        };
    }
}

impl Login {
    pub fn new(home: PathBuf, begun: Begun, more: More) -> Login {
        let shorter = std::env::var(SHORTER).ok().and_then(|ms| ms.parse().ok());
        Login {
            home,
            begun,
            more,
            limit: shorter.map_or(LIMIT, |ms| LIMIT.min(Duration::from_millis(ms))),
            state: watch::Sender::default(),
        }
    }

    /// Begins a read when it is time for one, and does not wait for it. The end of the server ends
    /// it.
    pub fn refresh(self: &Arc<Self>) {
        let mut plan = None;
        self.state.send_if_modified(|state| {
            plan = state.begin(self.limit);
            plan.is_some()
        });
        let Some(Plan { begin, limit }) = plan else {
            return;
        };
        let login = self.clone();
        tokio::spawn(async move {
            sleep_until(begin).await;
            let own = environment::own(login.begun);
            let result = match timeout(limit, read(&own, &login.home)).await {
                Ok(result) => result,
                Err(_) => Err(format!(
                    "the login shell took more than {} seconds",
                    limit.as_secs_f32()
                )),
            };
            (login.state).send_modify(|state| state.end(result, login.limit));
        });
    }

    /// For a program that starts. When it could not be read, this is what the login shell would have
    /// started with, and why.
    /// With what the person adds, and what somebody should tell them.
    pub async fn get(self: &Arc<Self>) -> (Environment, Vec<String>) {
        let (login, failed) = self.read_one().await;
        self.with_more(&login, failed)
    }

    /// What `look` finds in the environment of [`Login::get`], for the program with this name. A short environment can
    /// lack it only because the shell was slow. So then this waits for a later read, and never says that the program is
    /// not on the PATH of a shell that nobody could ask.
    pub async fn find<T>(
        self: &Arc<Self>,
        program: &str,
        look: impl Fn(&Environment) -> Option<T>,
    ) -> Result<(T, Vec<String>), String> {
        let mut states = self.state.subscribe();
        let mut until = None;
        loop {
            // Before the look, so that no later change is missed.
            states.borrow_and_update();
            let (login, failed) = self.read_one().await;
            let (all, notices) = self.with_more(&login, failed.clone());
            if let Some(found) = look(&all) {
                return Ok((found, notices));
            }
            let Some(why) = failed else {
                return Err(format!(
                    "there is no '{program}' on the PATH of your login shell"
                ));
            };
            let until = *until.get_or_insert_with(|| Instant::now() + self.limit * FINDS);
            let comes_later = match &*self.state.borrow() {
                State::Failed(failure) | State::Again(failure) => failure.next > until,
                State::NotRead | State::Reading | State::Good(_) => false,
            };
            if comes_later || timeout_at(until, states.changed()).await.is_err() {
                return Err(format!(
                    "Kea does not know where '{program}' is, because the login environment could not be read \
                     ({why}). Kea tries again, so try this again in a moment"
                ));
            }
        }
    }

    /// Waits until the login shell said it, and begins no read for that.
    pub async fn is_read(&self) {
        let mut states = self.state.subscribe();
        // The sender is in `self`.
        let _ = states
            .wait_for(|state| matches!(state, State::Good(_)))
            .await;
    }

    fn with_more(&self, login: &Environment, failed: Option<String>) -> (Environment, Vec<String>) {
        let (all, wrong) = (self.more)(login);
        let not_given = environment::not_given(login, &all);
        let short = failed.map(|why| {
            format!(
                "the login environment could not be read ({why}), so this program has a short one. \
                 Kea tries again, for programs that start later"
            )
        });
        (
            all,
            short.into_iter().chain(wrong).chain(not_given).collect(),
        )
    }

    async fn read_one(self: &Arc<Self>) -> (Arc<Environment>, Option<String>) {
        let mut states = self.state.subscribe();
        loop {
            self.refresh();
            match &*states.borrow_and_update() {
                State::Good(login) => return (login.clone(), None),
                State::Failed(failure) | State::Again(failure) => {
                    let own = Arc::new(environment::own(self.begun));
                    return (own, Some(failure.why.clone()));
                }
                State::NotRead | State::Reading => {}
            }
            // The sender is in `self`.
            let _ = states.changed().await;
        }
    }

    pub fn state(&self) -> watch::Ref<'_, State> {
        self.state.borrow()
    }
}

async fn read(own: &Environment, home: &Path) -> Result<Environment, String> {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", WATCHED]);
    command.arg(OsString::from(environment::shell(own)));
    command.args(["-l", "-i", "-c", PRINT]);
    let own = own.0.iter();
    let vars =
        own.map(|(name, value)| (OsString::from(name.clone()), OsString::from(value.clone())));
    command.env_clear().envs(vars);
    command.env("PATH", PATH).env("TERM", environment::TERM);
    command.current_dir(home);
    command.stdin(Stdio::piped()).stderr(Stdio::null());
    command.stdout(Stdio::piped());
    // Without a terminal: an interactive shell would take the one of `kea serve`.
    sys::lead_a_session(&mut command);
    let cannot = |e: io::Error| format!("cannot run the login shell: {e}");
    let mut shell = (tokio::process::Command::from(command).spawn()).map_err(cannot)?;
    // When this is dropped, the shell and all that it started are killed.
    let mut watch = shell.stdin.take().ok_or("the login shell has no input")?;
    let mut stdout = (shell.stdout.take()).ok_or("the login shell has no output")?;
    let mut said = Vec::new();
    let mut looked = 0;
    loop {
        if let Some(found) = parse(&said, looked)? {
            // What its startup files started stays. The shell itself can still hang at its end. It
            // is not collected yet, so its ID is still its own.
            let _ = shell.start_kill();
            let _ = watch.write_all(b"\n").await;
            return Ok(found);
        }
        if said.len() > MOST {
            return Err("the login shell says too much".to_owned());
        }
        looked = said.len();
        // Or others would wait for all of what is there to read.
        tokio::task::yield_now().await;
        if stdout.read_buf(&mut said).await.map_err(cannot)? == 0 {
            return Err("the login shell ended without its environment".to_owned());
        }
    }
}

/// The variables between the last two markers, or nothing when the end is not there yet. There is
/// none in the first `looked` bytes: to search them again each time would block the server.
fn parse(said: &[u8], looked: usize) -> Result<Option<Environment>, String> {
    let (begin, end) = (BEGIN.as_bytes(), END.as_bytes());
    // It can have come in two pieces.
    let from = looked.saturating_sub(end.len());
    let Some(at) = said[from..].windows(end.len()).position(|part| part == end) else {
        return Ok(None);
    };
    let before = &said[..from + at];
    let Some(at) = before.windows(begin.len()).rposition(|part| part == begin) else {
        return Err("the login shell says what makes no sense".to_owned());
    };
    let whole = &before[at + begin.len()..];
    let entries = whole.split(|byte| *byte == 0).filter_map(|entry| {
        let at = entry.iter().position(|byte| *byte == b'=')?;
        let (name, value) = (&entry[..at], &entry[at + 1..]);
        let text = |bytes: &[u8]| Text::from(OsString::from_vec(bytes.to_vec()));
        (at > 0 && !SKIP.contains(&name)).then(|| (text(name), text(value)))
    });
    let found = Environment(entries.collect());
    let is_path = |name: &Text| matches!(name, Text::Utf8(name) if name == "PATH");
    match found.0.iter().any(|(name, _)| is_path(name)) {
        true => Ok(Some(found)),
        false => Err("the environment of the login shell has no PATH".to_owned()),
    }
}
