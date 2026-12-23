# 4. Workers outlive the server

Status: proven on Linux (systemd 262) and macOS 27.2.1, also the way back after a failed update. Accepted with the pull request that added this record. Code: branch `trial-4-worker-survives`, folder `trials/4-worker-survives` (see `README.md` in this folder).

## Question

How does the server start a worker, so that programs go on when the server stops, crashes, or is updated? And how small can the worker be?

## What we looked at

| Reference | Answer | Why |
| --- | --- | --- |
| Kea v1, `screen.rs`, `status.rs` | **Copy** | Holds a terminal on libghostty-vt, and gives its state as terminal output. |
| Kea v1, `protocol.rs`, `pty.rs` | **Adapt** | Same frames. Each piece of output also says its place. One thread waits for all terminals. |
| OpenCode, `process-daemon` | **Differ** on ownership, **adapt** the log | Its daemon ends with its owner, or 120 s after a handoff that nobody takes. It has a raw log *and* an engine: its client replays the log while nothing was dropped, because that gives more scrollback, and uses the engine's snapshot after that. Our saved state does the second job. |
| Pi Roam, `supervisor.ts`, `worker.ts` | **Differ** | Its server stops the workers when it closes. A lock that the worker holds for its life: **copy**. |
| dtach | **Adapt** | It keeps no screen and asks the program to draw again. We do that only after a cut log. |
| shpool | **Differ** | One daemon holds all shells and an engine. `OOMPolicy=continue` in its unit: **copy**. |

## What we tried and measured

### Starting a worker on Linux

Each way ran through stop, restart, `kill -9`, a crash, and `daemon-reload`, with a counter and a shell. No line was lost and no process ID changed, except in the first row.

| Way | Programs go on | Finding |
| --- | --- | --- |
| Child with `setsid`, normal unit | **no** | systemd ends the whole control group. |
| Child with `setsid`, `KillMode=process` | yes | systemd's manual says "not recommended!", and it warns about left-over processes at each start. A program that took too much memory made systemd restart the server. |
| Transient scope for each worker | yes | Clean. |
| Transient service for each worker | yes | Clean. A name, a log, and a memory account of its own. Nothing special in the server's unit. |

- `OOMPolicy=continue` is needed. Without it, one program that ran out of memory ended every program of the project.
- With `ExitType=cgroup`, a daemon that a user started in a pane stayed when the worker ended. (Not run without it.)
- The unit needs a new name at each start: such a daemon keeps the old unit alive.

### Starting a worker on macOS

The same cases ran with a launchd agent: stop, restart, `kill -9`, a crash, a reload, and a worker that replaces itself.

| Way | Programs go on | Finding |
| --- | --- | --- |
| Child in the server's process group | **no** | launchd ends the job's process group. |
| The same, with `AbandonProcessGroup` | yes | Works, but it is a setting in the server's agent that must never be missing. |
| Child with `setsid` | yes | Clean. Nothing special in the server's agent. |

No line was lost and no process ID changed in the last two rows.

### A worker can replace itself

The worker runs the new binary with `exec`. It stays the same process, so it keeps its programs and terminals. No line was lost, and exit codes still arrived. **So the rule "a new version reaches a project only when its programs have ended" is wrong.**

But a new binary that starts and then fails ended every program. Two steps now prevent that (`update.py`):

1. **Rehearsal.** The new binary runs as a child, with the real state and copies of the real terminals. It takes over, says which terminals it has and where their output ends, and stops. It reads no output. A wrong answer, or none in 5 s: no update.
2. **Way back.** Just before `exec`, the worker makes a copy of itself (`fork`). The copy keeps every terminal open and waits. When the new binary has everything, it says so before it reads its first byte, and the copy ends. If it crashes, or says nothing in 5 s, the copy ends it and goes on as the worker.

| The new binary | Without the two steps | With them |
| --- | --- | --- |
| fails or hangs in the rehearsal, or has a wrong state | not tried | refused, the same worker goes on |
| crashes when it takes over | **every program ended** | programs live, no line lost, the old version goes on |
| hangs when it takes over | not tried | the same, after 5 s |
| crashes 1 s after it took over | not tried | **every program ended**, as with any crash of a worker |

- After a way back, the worker has a new process ID, and it is no longer the parent of its programs. It sees that a program ended, but not its exit code: it says `unknown`. A good update after that worked.
- The programs wait during an update: about 0.16 s with 20 terminals and full logs of 8 MB.
- The way back cannot last longer. Once the new binary has read output, the copy's state is too old.
- **The old worker does both steps, so they must be in the first version.** They are about 100 lines.

### Thin or full: the honest comparison

*Thin*: the worker keeps raw output, and the server has the engine. *Full*: the engine is in the worker.

| | Thin | Full |
| --- | --- | --- |
| A bug in the engine, on bytes that any program can send | ends the server, which starts again. It can fail again on the same bytes, so it must be able to skip that terminal. | **ends every program of the project** |
| An update of the engine, the part that changes most | a server restart, no risk for programs | `exec` of the worker, with a rehearsal and a way back. A crash that comes later still ends the programs. |
| Memory, 20 terminals with 12000 lines | 13 MB, and the server then holds the engines: moved, not saved | 143 MB |
| A program asks the terminal while no server runs | **no answer until the server is back** | answered at once |
| Output while no server runs | kept up to a limit, then cut | never cut |
| What must be right | places, sizes, ages, "answered up to", a saved state | a snapshot |

**I recommend thin, for one main reason: a crash of the engine must not end programs.** The engine is the largest part, it changes most, and it reads bytes that any program can send. In the server, a crash costs a restart. In the worker, it costs the work of the user, and no rehearsal finds it before. That engine updates are only server restarts is a second, smaller reason. Memory is not a reason.

Full is simpler and has no gap while the server is away. Its best form is one full worker for each pane, where an engine crash ends one program. Choose that if you want no gap more than you fear a crash.

### The weak point of thin, with real programs

The server was away for 0.1, 0.5, 1, 1.5, 2, and 30 s while Neovim and Claude Code started, were resized, or got the focus. Claude Code only came to its first screen in a temporary folder. Nothing hung. After the server was back, both had the right screen, and Neovim took keys at once.

| | What happened |
| --- | --- |
| Neovim starts | It waits about 1 s for its colours. From 0.5 s on, it always shows one line: `E1568: Terminal did not respond to DSR request`. At 0.1 s, sometimes. |
| Neovim is resized | It ignores the system's signal and waits for a report in the terminal's stream (mode 2048), which the engine sends. The server sends it when it is back. |
| Claude Code starts | It draws at once. In another run without answers it asked fewer questions later, so it probably uses fewer features in that session. |
| Claude Code is resized | It draws at once. |
| Focus | No effect in either. |
| A program asks, gives up, and ends (`nvim +qa`, after 1.1 s) | **The late answers land in the shell as typed text**, about 300 characters. |

The last row needed a fix, so we built it: the worker says how old its output is, and the server does not answer questions older than **1 s**. With that, the shell stayed clean at every length. The price: a program that would wait longer than 1 s gets no answer at all.

**This does not change the recommendation.** It only touches a program that asks in the moment without a server. A restart took about 60 ms, and the server starts programs itself. It makes the margin smaller: if servers were often away for seconds, full would be better.

### Could the worker answer the first questions itself?

At their start, the programs ask:

| Question | Neovim | Claude Code | The answer needs |
| --- | --- | --- | --- |
| Device attributes (DA1) | yes | yes | nothing, it is fixed |
| Status (DSR 5) | yes | | nothing, it is fixed |
| Name (XTVERSION) | | yes | nothing, it is fixed |
| Background colour (OSC 11) | yes | | the theme |
| Keyboard mode, other modes, a setting | yes | yes | the state of the terminal |
| Cursor position, size in pixels, graphics | | yes | the state of the terminal |

We answered only the three fixed ones at once (`fixed.py`):

| | Nobody answers | Fixed ones at once, the rest never | Fixed ones at once, the rest after 0.5 s |
| --- | --- | --- | --- |
| Neovim shows `E1568` | yes | no | no |
| Neovim sees a light background | no | no | yes |
| Claude Code goes on to ask for modes, graphics, and the cursor | no | yes, and gets no answer | yes |

So it helps, and finding three fixed texts in the output needs no parser. **We did not build it, and I recommend to leave it out now:**

- The hard part is not the answer but the account of it. "Answered up to here" is one place. With some questions answered and others open, the worker must list each one, and the server must leave exactly those out. A mistake gives an answer twice, and that can land in the shell as text.
- The questions that need the state would bring the engine back.
- It wins little: one line in Neovim, and perhaps some features in a Claude Code session, only for a program that starts in the 60 ms of a server restart.

It can come later without a break, as a new message in which the server gives the worker the texts and their answers.

### The log

- **Replay is fast.** 100 MB of text took the engine 107 ms, and of Neovim's scrolling 346 ms. Through the socket, 96 MB took 0.16 s.
- **It never blocks.** With no server, a program wrote 50 MB in under 2 s. An 8 MB log kept the last 9538 lines.
- **A cut log shows a wrong screen.** With a very small log, Claude Code lost its input sign and had its status line twice, and Neovim had 11 of 22 rows wrong. One resize and back repaired both. Old scrollback stays lost.
- **A state in front of the log prevents that.** The server gives it now and then. The worker keeps these bytes, drops the log before them, and never reads them.
- **The log must hold each size at its place.** With only the last size, 9 of 9 lines came back wrong.
- **Passing the terminal's descriptor to the server** (`SCM_RIGHTS`): with nobody reading, the program stands still, on Linux and macOS. Rejected.

### After a crash

Every state is in two types, `Found` with `Project`, and `Saved` (`server.rs`):

| What the server finds | State | What it does |
| --- | --- | --- |
| Saved project, live worker | `Running` | reconnects |
| Saved project, no worker | `Stopped` | shows it, and can start a new worker |
| Live worker, project is gone | `Orphan` | shows it, never ends it by itself |
| Worker that does not answer in 2 s | `Silent` | shows it |
| Worker of a version it cannot use | `Foreign` | shows it, never ends it |
| Socket or lock file without a worker | nothing | removes the files. The kernel frees a dead worker's lock, so no process IDs are compared. |
| Unit that failed at the start | nothing | gives the error. systemd drops the unit. |
| Server died while it saved | `Saved::Read` | the old file is whole: the new one is written beside it and swapped |
| File of projects is broken | `Saved::Broken` | keeps it aside, and shows live workers as orphans |

**Two servers at the same time:** ten started together, and one won the lock on the folder. The other nine ended with "another server has this folder". After `kill -9` of the winner, the next one started normally.

### One worker per project or per pane

| | Per project | Per pane |
| --- | --- | --- |
| Memory, 20 terminals with 12000 lines | 13 MB | 20 MB |
| A worker crash ends | all programs of the project | one program |
| Start | 8.5 ms for each project | 8.5 ms for each pane |
| After a crash | a project has a worker or has none | a project can be half alive: one more state to show |
| Many at once | few | 100 workers, 30 of them dead: found and cleaned in 4 ms. `systemctl --user stop '<name>-worker-*'` ended all. macOS has no such command. |
| A Neovim that several panes share | belongs to the project's worker | belongs to no pane: needs a worker of its own |

One worker that hangs made the toy's start 2 s long, in both shapes. The server must open first and add each project when it answers.

**I would choose one per project.** Memory, start time, and cleanup are fine in both, so they do not decide. What decides:

- A shared Neovim belongs to a project, not to a pane. With one worker per pane it needs a second kind of worker.
- After a crash, a project has its programs or has not. There is no half.
- The one strong reason for a worker per pane is a smaller loss in a crash. A thin worker takes most of that away: it reads nothing that a program sends, so little can crash it.

This depends on thin. With a full worker I would choose one per pane.

### A shared Neovim

Neovim ran under the worker without a terminal, with `--listen` on a socket. The server was restarted and then killed. It was the same process, with its unsaved line. The server attaches to that socket as its only UI, as trial 3 needs.

### An old worker with a newer server

Version 2 of the protocol has a new optional field (how old the output is) and a new message (start a program without a terminal).

| | Result |
| --- | --- |
| Old worker, new server | Works. The field is missing, so late answers are possible as before. The new message is refused with a reason, and the connection goes on. |
| The old worker then replaces itself | Same programs. The new message works. |
| New worker, old server | Works. The old server skips the field. |

"Without a terminal" had to be a new message. As an optional field, an old worker would skip it and start Neovim the wrong way.

## Decision

1. **Linux:** a transient user service for each worker, with `Type=exec`, `OOMPolicy=continue`, `ExitType=cgroup`. Without a systemd user manager: a child with `setsid`.
2. **macOS:** a child with `setsid`, because launchd ends a job by its process group. *Changed on 2026-12-23: a launchd job starts it, [see below](#macos-the-group-of-an-app).*
3. **A thin worker.** The server has the engine, answers the programs, and leaves questions older than 1 s without an answer.
4. **One worker per project**, because of the shared Neovim, and because a thin worker seldom crashes.
5. **The saved state is plain terminal output**, not Ghostty's snapshot. Ghostty says that its format "isn't covered by the ABI promise". Ours is as small (493 KB against 506 KB), and any engine can read it.
6. **Neovim lives in the project's worker**, started without a terminal.
7. **Update a worker with `exec`**, only when it is needed, and always with the rehearsal and the way back.
8. **The worker answers no questions**, also not the fixed ones.

**The first protocol**

- To the worker: *hello*; *start* a program in a terminal; *start* one without a terminal; *watch* from a place in the output; *input*, with "this answers the questions before place N"; *resize*; *signal*; *keep this state* for place N; *forget* an ended program; *become this binary*.
- From the worker: *hello* with all programs (process, kind, size, running or ended or ended without a known exit code, end of the output, answered up to, how old the output is); *started*; *output*, *size*, or *state* at a place; *output was cut* from here to there; *ended*; *refused*.

**What Kea needs from the system.** Kea reads these and tells the user. It does not change them.

| Need | Check | On this PC |
| --- | --- | --- |
| A systemd user manager | `systemctl --user show -P Version` | 262 |
| Lingering, or programs end at the last logout | `loginctl show-user $USER -P Linger` | yes |
| For the fallback only: `KillUserProcesses` is off. Our units are not in a login session. | `busctl get-property org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager KillUserProcesses` | off |

A reboot ends every program.

**A `$` in a path, on systemd 250 to 253:** systemd puts variables in the place of `$NAME` in the arguments of a unit. From version 254 on, `--expand-environment=no` turns that off. Before, Kea writes `$$` for `$`. When systemd reads its files again (`daemon-reload`) at the moment of a start, `$$` can stay as it is, and the worker or server does not start, because its path is wrong. It needs a `$` in the path of the state or of `kea`, and the next start works.

## What it costs

- The gap while the server is away, as measured above.
- A server that hangs but keeps its connection makes a noisy program wait. The worker should drop a client that reads nothing for some seconds. Not built.
- The saved state leaves out Kitty images, prompt marks, and a cursor saved with `ESC 7`, as in Kea v1.
- A crash of the worker ends every program of the project. An update is protected only until the new binary has taken over.
- After an update that went back, exit codes of the running programs are lost.

## Proposed change to the architecture

Section 3, table:
- **Worker** owns, old: "The pseudo-terminals, their screen state, and the Neovim processes of one project". New: "The pseudo-terminals, their recent raw output, and the Neovim processes of one project".
- **Server** owns, old: "Projects, tabs, layout, hidden panes, the command registry, events, access, connections". New: "Projects, tabs, layout, hidden panes, the screen state of each terminal, the command registry, events, access, connections".

Section 3, "The worker is small on purpose":
- Old: "A running shell or Claude Code ends when the owner of its terminal ends. It cannot be moved to a new process. So:"
  New: "A running shell or Claude Code ends when the owner of its terminal ends. So:"
- Old: "The worker holds programs and their screen state, and nothing else. It knows no commands, layout, plugins, or agents."
  New: "The worker holds programs, their raw output up to a limit with each size, and a state that the server gave it. It never reads what is in them. It has no terminal engine, and knows no commands, layout, plugins, or agents. The server builds the screen and answers the programs. It does not answer a question older than 1 second."
- Old: "A change to the worker is expensive: a new version reaches a project only when its programs have ended. Avoid it."
  New: "A change to the worker is a risk: a running worker can replace itself with a new binary (`exec`) and keep its programs. The new binary first rehearses with the real state, and a copy of the old worker goes on if the new one does not take over. A crash after that ends the programs. Avoid it."
- Old: "The worker keeps a Neovim process alive, but does not read its messages."
  New: "The worker starts Neovim without a terminal and keeps it alive, but does not read its messages."
- Old: "The server starts workers so that they are not in its own process group or service group. On Linux, a systemd service ends its whole control group by default, so the unit or the worker's start must prevent that. launchd on macOS needs the same check."
  New: "On Linux, the server starts each worker as a transient systemd user service of its own. On macOS, it starts each worker as a child in a session of its own (`setsid`), because launchd ends a job's whole process group."
- Old: "It handles a worker with no saved project and a project with no worker."
  New: "It handles a worker with no saved project and a project with no worker. A lock on the profile's folder allows one server. The server opens before all workers have answered."

Section 4, table: `kea-worker` may depend on "protocol" (old: "protocol, term"). `kea-server` may depend on "protocol, term, nvim" (old: "protocol, nvim").

Section 5, "What crosses the network for a terminal": old: "The worker keeps a second one, which answers the program and serves a client that comes later." New: "The server keeps a second one, which answers the program and serves a client that comes later."

Section 5, new, after "Versions differ in daily use":

> **A worker can be weeks older than its server.** Both sides say their version and the oldest version they still work with.
> - A new field is optional, and it must be safe to skip. If skipping it does the wrong thing, it is a new message.
> - A worker refuses a message it does not know, and the connection goes on. The server then does without it, or offers to update the worker.
> - A server never ends a worker because of its version. It shows a worker that it cannot use.
> - Each change is tested with an old worker binary and a new server, and the other way round.

## Not checked

- macOS: the harder cases (orphans, a full log, a memory kill, real programs without answers, an old worker with a new server), and if launchd's "light resource limits" reach a worker. The rehearsal and the way back ran there and passed: five bad binaries did no harm, and a good update with 20 terminals paused the worker for 71 to 169 ms.
- A real logout and a reboot. For Linux, what we say comes from systemd's manual. For macOS, the manual does not say what a logout does to a worker in its own session.
- A new worker binary that takes over well and has a bug that shows later.
- Claude Code in real work, with long output.
- What Claude Code leaves out when it gets no answers. We saw only that it asks less.
- A worker unit without `ExitType=cgroup`.
- A terminal whose output crashes the engine, and how the server skips it.
- Folder and environment for a program: the toy does not have them.

## Found when it was built

2026-12-23. The decision stays. The way back has one more limit than the table above says:

- **While the new binary takes over, the copy must live too.** If the copy dies before it has said "go", every program of the project ends. If the new binary dies, the copy goes on, as planned.
- It is most likely when memory runs out, because an update needs room for a second copy of the logs and states: with 20 full logs and 75 MB of states, a worker went from 209 MB to 430 MB. So the server checks the free memory first, and updates one worker at a time.

The details are in [the protocol, "What can still go wrong"](../protocol.md#what-can-still-go-wrong).

## macOS: the group of an app

2026-12-23. Oladayo decided: on macOS, a launchd job that runs once starts the server that starts by itself, and one job for each worker. This replaces point 2 of the decision.

**What was wrong.** The table above looked only at a server that launchd runs. There, `setsid` is enough. It is not enough when an app started the server. The kernel keeps a group for each app, the "coalition". A child inherits it, also after `setsid` and a double `fork`. When the app is quit, macOS can end the whole group.

**What the Mac measured** (macOS 27.2, Ghostty 1.3.1):

| Process | Group |
| --- | --- |
| Ghostty | 66649 |
| `kea serve` by hand, its worker, a program | 66649 |
| A server after `fork`, `setsid`, `fork`, its worker, a program | 66649 |
| A server that a launchd job started, its worker, a program | 66651 |

After the ended job was removed (`bootout`), its server, worker, and program went on.

**What the Mac measured with the built way** (commit `5a34180`, macOS 27.2, the same day):

| Process | Group |
| --- | --- |
| Ghostty | 66935 |
| The server that started by itself | 66937 |
| Its two workers | 66941 and 66945 |
| `kea serve` by hand | 66935, as Ghostty |
| Its two workers | 66953 and 66955 |

- **Everything went on after Ghostty quit:** the programs of both servers, and the server that started by itself.
- **Speed and priority are the same as in the terminal.** 3 million rounds of SHA-1 in Python, six times each: 0.79 to 0.84 s in Kea, 0.81 to 0.87 s in Ghostty. The server, the workers, and a program have priority 31 and nice 0.
- **Not tested:** over SSH, nobody at the screen, a logout, and the real Force Quit.

**What others report.** herdr issues [4920](https://github.com/herdrdev/herdr/issues/4920) (a normal quit) and [5205](https://github.com/herdrdev/herdr/issues/5205) (Force Quit): the server and all its programs ended with the terminal app. The system log there names the group.

**What we could not reproduce.** On our Mac, everything went on after a normal quit, a `Cmd+Q` event, `forceTerminate`, and the removal of the app's job. A real Force Quit is not tested yet.

**Why the job ends at once.** The same log shows that macOS also removes the *jobs* that belong to the app, and ends their processes. When our job has ended, there is nothing to end.

**Apple advises against it.** `launchd.plist(5)`, dated 30 July 2019, says that a job "MUST NOT" do "the moral equivalent of `daemon(3)` by calling `fork(2)` and have the parent process `exit(3)`". We read this as a rule for a daemon that launchd shall manage. The same manual has `AbandonProcessGroup`, so that launchd does not kill the rest of the job's process group. The sentence is still in the manual of macOS 27.2, under EXPECTATIONS. **Apple promises nothing here, and a new macOS can break it.**

**How you see that it broke.** The test `the_server_and_each_worker_have_a_group_of_their_own` fails, and it always prints the groups. By hand, this prints the group of each process. The terminal app, the server (`kea server show`), and each worker (`kea worker list`) must have different numbers:

```sh
python3 -c 'import ctypes,sys
l=ctypes.CDLL("/usr/lib/libSystem.B.dylib")
for p in sys.argv[1:]:
  b=(ctypes.c_uint64*5)(); n=l.proc_pidinfo(int(p),20,ctypes.c_uint64(0),b,40); print(p, b[0] if n>0 else "failed")' <process> <process>
```

The way around: run `kea serve` by hand in a terminal app that you never quit.

**One job for each worker**, because a graphical program that is started in a pane joins the group of its worker. Its Force Quit can then end that project, and not all of them.

**When the user is not logged in at the screen**, as over SSH to a Mac that only started, launchd has no `gui/<uid>` domain. Then the server and the workers start with `setsid`, because no app owns the group. There is also a `user/<uid>` domain without a login (`launchctl(1)`). We do not use it: programs there run in the "Background" context, where herdr issue [966](https://github.com/herdrdev/herdr/issues/966) reports that the Keychain fails. When the domain is there and launchd refuses the job, Kea says so, and does not take the other way in silence.

**What can stay after a crash**

| The one that starts is killed | What stays | Who cleans |
| --- | --- | --- |
| before launchd has the job | the job file | the next server |
| before the job is removed | the job file, and an ended job in launchd's list. The server or worker runs | the next server. The ended job blocks nothing, because each label is new |

The job file has the job's label as its name, and it stays until launchd has forgotten the job. So a server that starts finds these jobs without reading the output of `launchctl`, which is "NOT API". It never removes a job whose process still runs.

**Open**

- **A logout at the screen** while programs run. herdr issue [4100](https://github.com/herdrdev/herdr/issues/4100) reports a server that lived on without user names and DNS in its panes, until it was started again.
- **The speed of programs on a later macOS.** The job is `Interactive`, because launchd limits a job without a type. The manual does not say what holds for a process that outlives its job. On macOS 27.2, we saw no limit.
- **Permissions.** macOS probably asks for `kea` and no longer for the terminal app, such as for Documents or the local network.
