//! The process of one plugin, and what it says. Nothing that comes out of it is believed.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Weak};
use std::time::Duration;

use kea_protocol::client::Command;
use kea_protocol::rpc::Reason;
use kea_protocol::state::PaneId;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdout};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use super::needs::Needs;
use super::{Call, LATE, STARTS_IN, cage};
use crate::core::Core;
use crate::model::refuse;
use crate::notify;
use crate::registry::Object;
use crate::sys;

/// How many calls one plugin works on, and how many programs one call can have at once.
const MOST_CALLS: usize = 100;
/// Of a line that comes out of a plugin. `host.js` has it too.
const MOST_LINE: usize = 1 << 20;
const ANSWERS_IN: Duration = Duration::from_secs(30);
/// A program ends so long before its call, so that the plugin can still answer.
const BEFORE_ITS_CALL: Duration = Duration::from_secs(2);
/// While so much waits for a plugin that does not read, nobody listens to it, and no result is added.
const MOST_UNREAD: usize = 8 << 20;
/// For the processes that do not run Node yet.
static BEGINS: Semaphore = Semaphore::const_new(4);

/// What `host.js` says.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Says {
    /// Node runs, and nothing of the plugin yet.
    Begun,
    Ready,
    Done {
        id: u64,
        text: String,
    },
    Failed {
        id: u64,
        error: String,
    },
    /// The call `id`, or 0 for what runs by itself. `want` is the number of this wish.
    Want {
        id: u64,
        want: u64,
        what: What,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum What {
    Run {
        line: String,
        values: Object,
    },
    Notify(Value),
    /// Without a word, it takes away what is there.
    Footer {
        word: Value,
        of: Value,
    },
    /// What the plugin keeps, as JSON in a text.
    Get,
    Set(String),
    /// The same in memory only, of an account or of none.
    Recall(Option<String>),
    Remember(Option<String>, String),
    Accounts(Value),
}

impl What {
    async fn done(
        self,
        core: &Arc<Core>,
        name: &str,
        turn: u64,
        needs: &Needs,
        from: Option<PaneId>,
    ) -> Result<Value, String> {
        match self {
            What::Run { line, values } => needs.run(core, name, &line, &values, from).await,
            What::Notify(Value::Object(args)) => {
                let sent = notify::send_for_plugin(core, name, args).await;
                sent.map(|()| Value::Null).map_err(|refusal| refusal.why)
            }
            What::Notify(_) => Err("'notify' takes an object, such as { title }".to_owned()),
            What::Footer { word, of } => {
                let object = |value| match value {
                    Value::Null => Ok(None),
                    Value::Object(object) => Ok(Some(object)),
                    _ => Err("'footer' takes objects, such as { text }, { project }".to_owned()),
                };
                super::says(core, name, turn, object(word)?, object(of)?)
            }
            What::Get => super::kept(core, name).await.map(Value::from),
            What::Recall(of) => {
                let all = core.plugins.all.borrow();
                let memory = all.get(name).and_then(|plugin| plugin.memory.get(&of));
                Ok(memory.map_or(Value::Null, |memory| Value::from(&**memory)))
            }
            What::Remember(of, value) => {
                super::remember(core, name, turn, of, value).map(|()| Value::Null)
            }
            What::Accounts(names) => {
                let names = serde_json::from_value(names).map_err(|_| super::NO_NAMES)?;
                super::has_accounts(core, name, turn, names).map(|()| Value::Null)
            }
            What::Set(value) => (super::keep(core, name, turn, value).await).map(|()| Value::Null),
        }
    }
}

pub struct Process {
    child: Child,
    from: ChildStdout,
    /// What came and was not read yet.
    came: Vec<u8>,
    seen: PathBuf,
    name: String,
    needs: Needs,
    /// The load that started it.
    turn: u64,
}

/// The calls by their numbers.
pub type Waits = BTreeMap<u64, Wait>;

pub struct Wait {
    until: Instant,
    call: Call,
    /// Its programs, which end with it.
    runs: JoinSet<()>,
}

impl Process {
    pub async fn start(
        node: &Path,
        name: &str,
        folder: &Path,
        commands: &[Command],
        needs: Needs,
        turn: u64,
    ) -> Result<Process, String> {
        let mut command = cage::node(node, folder, needs.network).await?;
        command.args(["--input-type=module", "-e", include_str!("host.js"), "--"]);
        command.arg(cage::seen(folder));
        let names = commands.iter().filter_map(|c| c.name.split_once('.'));
        command.args(names.map(|(_, name)| name));
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        sys::leave_no_core(command.as_std_mut());
        let no = |e| format!("a plugin needs the sandbox {}: {e}", cage::PROGRAM);
        // Or many loads one after the other would be many processes.
        let begins = BEGINS.acquire().await.expect("nobody closes it");
        let mut child = command.kill_on_drop(true).spawn().map_err(no)?;
        let from = child.stdout.take().expect("it is a pipe");
        let errors = child.stderr.take().expect("it is a pipe");
        // At the same time, because one that nobody reads stops the plugin.
        let said = tokio::spawn(async move {
            let mut said = Vec::new();
            let _ = errors.take(64 << 10).read_to_end(&mut said).await;
            said
        });
        let mut process = Process {
            child,
            from,
            came: Vec::new(),
            seen: cage::seen(folder).to_owned(),
            name: name.to_owned(),
            needs,
            turn,
        };
        // This goes on when nobody waits for the plugin any more, and only then the process is dropped: `bwrap` that is
        // killed before it runs Node leaves a child that waits for it for ever.
        let begun = tokio::spawn(async move {
            let _begins = begins;
            let begun = timeout(STARTS_IN, process.next()).await;
            (process, begun)
        });
        let (mut process, begun) = begun.await.expect("it does not panic");
        let first = match begun {
            Ok(Ok(Says::Begun)) => process.next().await,
            Ok(other) => other,
            Err(_) => Err(LATE.to_owned()),
        };
        match first {
            Ok(Says::Ready) => {
                said.abort();
                Ok(process)
            }
            Ok(_) => Err(GARBLED.to_owned()),
            Err(why) => {
                let said = timeout(Duration::from_secs(1), said).await;
                let said = said.ok().and_then(Result::ok).unwrap_or_default();
                Err(place(&String::from_utf8_lossy(&said), &process.seen).unwrap_or(why))
            }
        }
    }

    /// Can be dropped while it waits: nothing gets lost.
    async fn next(&mut self) -> Result<Says, String> {
        loop {
            if let Some(end) = self.came.iter().position(|byte| *byte == b'\n') {
                let line = self.came.drain(..=end);
                return serde_json::from_slice(line.as_slice()).map_err(|_| GARBLED.to_owned());
            }
            if self.came.len() > MOST_LINE {
                return Err("it wrote a line of more than 1 MB".to_owned());
            }
            if !matches!(self.from.read_buf(&mut self.came).await, Ok(1..)) {
                let ended = timeout(Duration::from_secs(1), self.child.wait()).await;
                return Err(match ended {
                    // SIGABRT, or 128 and its number: how the sandbox on Linux tells it.
                    Ok(Ok(status)) if status.signal() == Some(6) || status.code() == Some(134) => {
                        "it ended by an abort, as Node does when 256 MB of memory are not enough"
                            .to_owned()
                    }
                    Ok(Ok(status)) => format!("it ended ({status})"),
                    _ => "it closed its output".to_owned(),
                });
            }
        }
    }

    /// Answers calls until nobody can send one any more and the last one ended, or until something is wrong, which it
    /// gives. `fault`: hears what went wrong outside of a call, after which it goes on.
    pub async fn answer(
        mut self,
        core: Weak<Core>,
        mut calls: mpsc::UnboundedReceiver<Call>,
        waits: &mut Waits,
        fault: impl Fn(String),
    ) -> Option<String> {
        let mut to = self.child.stdin.take().expect("it is a pipe");
        // First, it starts what runs by itself.
        let (mut last, mut unsent) = (0, b"{\"id\":0}\n".to_vec());
        let (tell, mut did) = mpsc::unbounded_channel();
        // The short wishes of calls, and all of what runs by itself.
        let (mut short, mut own) = (JoinSet::new(), JoinSet::new());
        // The wishes in `own`.
        let mut own_wants = BTreeSet::new();
        loop {
            // A new version took its place.
            let is_old = calls.is_closed() && calls.is_empty();
            if is_old && waits.is_empty() {
                return None;
            }
            if is_old {
                own.abort_all();
                // A call can wait for one of them.
                for want in std::mem::take(&mut own_wants) {
                    let _ = tell.send((want, Err(IS_OLD.to_owned())));
                }
            }
            // The numbers grow, so the first one is the oldest.
            let oldest = waits.values().next().map(|wait| wait.until);
            tokio::select! {
                // Also when there are too many, or it would not see that the plugin was removed.
                call = calls.recv(), if !is_old => {
                    let Some(call) = call else { continue };
                    if waits.len() >= MOST_CALLS {
                        let why = "the plugin has too much to do. Try it again later";
                        let _ = call.answer.send(refuse(Reason::NoRoom, why));
                        continue;
                    }
                    last += 1;
                    let from = match (call.from, call.far) {
                        (Some(pane), _) => json!({ "pane": pane }),
                        (None, Some(pane)) => json!({ "pane": pane, "far": true }),
                        (None, None) => json!({}),
                    };
                    let line = json!({ "id": last, "command": call.command, "args": call.args, "from": from });
                    unsent.extend(format!("{line}\n").into_bytes());
                    let until = Instant::now() + ANSWERS_IN;
                    let runs = JoinSet::new();
                    waits.insert(last, Wait { until, call, runs });
                }
                Some((want, done)) = did.recv(), if unsent.len() < MOST_UNREAD => {
                    own_wants.remove(&want);
                    let line = match done {
                        Ok(done) => json!({ "did": want, "done": done }),
                        Err(why) => json!({ "did": want, "why": why }),
                    };
                    unsent.extend(format!("{line}\n").into_bytes());
                }
                said = self.next(), if unsent.len() < MOST_UNREAD => {
                    let (id, text) = match said {
                        Ok(Says::Done { id, text }) => (id, Ok(text)),
                        Ok(Says::Failed { id: 0, error }) => {
                            fault(place(&error, &self.seen).unwrap_or(error));
                            continue;
                        }
                        Ok(Says::Failed { id, error }) => (id, Err(error)),
                        Ok(Says::Want { id: 0, want, .. }) if is_old => {
                            let _ = tell.send((want, Err(IS_OLD.to_owned())));
                            continue;
                        }
                        Ok(Says::Want { id, want, what }) => {
                            let tell = tell.clone();
                            let by_itself = Instant::now() + ANSWERS_IN;
                            let its = match (waits.get_mut(&id), &what) {
                                (Some(wait), What::Run { .. }) => {
                                    let until = wait.until - BEFORE_ITS_CALL;
                                    Some((&mut wait.runs, wait.call.from, until))
                                }
                                // Those are short, and nothing is lost when the call ends before them.
                                (Some(_), _) => Some((&mut short, None, by_itself)),
                                (None, _) if id == 0 => Some((&mut own, None, by_itself)),
                                // Else a timer of an ended call would go on beside a new version.
                                (None, _) => None,
                            };
                            let Some((runs, from, until)) = its.and_then(|its| {
                                while its.0.try_join_next().is_some() {}
                                (its.0.len() < MOST_CALLS).then_some(its)
                            }) else {
                                let why = "its call has ended, or has 100 programs or wishes already. A timer belongs in 'start'";
                                let _ = tell.send((want, Err(why.to_owned())));
                                continue;
                            };
                            if id == 0 {
                                own_wants.insert(want);
                            }
                            let turn = self.turn;
                            let (name, needs) = (self.name.clone(), self.needs.clone());
                            let core = core.clone();
                            runs.spawn(async move {
                                let Some(core) = core.upgrade() else { return };
                                let done = what.done(&core, &name, turn, &needs, from);
                                let done = (timeout_at(until, done).await)
                                    .unwrap_or_else(|_| Err(TOO_LONG.to_owned()));
                                let _ = tell.send((want, done));
                            });
                            continue;
                        }
                        Ok(Says::Begun | Says::Ready) => return Some(GARBLED.to_owned()),
                        Err(why) => return Some(why),
                    };
                    let Some(Wait { call, .. }) = waits.remove(&id) else {
                        return Some(GARBLED.to_owned());
                    };
                    // Whoever asked can be gone.
                    let _ = call.answer.send(text.or_else(|error: String| {
                        let why = place(&error, &self.seen).unwrap_or_default();
                        refuse(Reason::Plugin, format!("'{}' failed: {why}", call.command))
                    }));
                }
                wrote = to.write(&unsent), if !unsent.is_empty() => match wrote {
                    Ok(count) => drop(unsent.drain(..count)),
                    // It ended, and then `next` says how.
                    Err(_) => unsent.clear(),
                },
                () = sleep_until(oldest.unwrap_or_else(Instant::now)), if oldest.is_some() => {
                    let command = waits.values().next().map_or("", |wait| &wait.call.command);
                    let seconds = ANSWERS_IN.as_secs();
                    return Some(format!("'{command}' gave no answer in {seconds} seconds"));
                }
            }
        }
    }
}

const TOO_LONG: &str = "it did not end in 30 seconds, or in those of its call";
/// For what an old version still wants by itself, and for its state.
pub const IS_OLD: &str = "a new version of the plugin runs now, and only that one does this";
const GARBLED: &str =
    "it wrote something to its output that is no answer. Use 'console.log' or 'return'";

/// The place and the message in what Node says about an error, such as `background.ts:7:12: Unexpected token`.
fn place(error: &str, seen: &Path) -> Option<String> {
    let folder = format!("{}/", seen.display());
    let own = |text: &str| {
        let (_, own) = text.split_once(&folder)?;
        let own = own.trim_end_matches(')');
        // Not the file that an import did not find.
        // And not `host.js`, which has the name `[eval1]`.
        (own.ends_with(|c: char| c.is_ascii_digit()) && !own.starts_with('['))
            .then(|| own.to_owned())
    };
    let (said, stack) = error.split_once("\n    at ").unwrap_or((error, ""));
    let lines: Vec<&str> = said.lines().collect();
    // Node can say the place first and show the code there, often with a mark below the column. Then the message comes
    // after an empty line.
    let mark = lines
        .iter()
        .rposition(|line| line.trim_start().starts_with('^'));
    let header = lines.iter().rposition(|line| own(line).is_some());
    let after = match header {
        Some(at) => at + (lines[at..].iter().position(|line| line.is_empty())).unwrap_or(0),
        None => mark.map_or(0, |mark| mark + 1),
    };
    let message = (lines[after..].iter()).find(|line| !line.trim().is_empty())?;
    let marked = mark.and_then(|mark| {
        let file = lines[..mark].iter().rev().find_map(|line| own(line))?;
        Some(format!("{file}:{}", lines[mark].find('^')? + 1))
    });
    let called = || stack.lines().find_map(own);
    let message = message.replace(&folder, "");
    let whole = match marked.or_else(called).or_else(|| own(lines[header?])) {
        Some(place) => format!("{place}: {message}"),
        None => message,
    };
    Some(whole.chars().take(1000).collect())
}
