# The protocol

What goes over a connection, for someone who writes one side of it in any language. Today it has the link between a server and a worker. The link between a client and a server comes later, with the same frames and the same hello.

**Compatibility promise:** it starts when Kea is first used for real work, at the end of milestone B. Until then, version 1 may change freely.

Examples of every message, as they are on the wire: `crates/kea-protocol/tests/protocol/`.

## Frames

| Bytes | What |
| --- | --- |
| 4 | Length of what follows, the kind included. Big-endian, like every number outside JSON. |
| 1 | Kind |
| the rest | Content |

| Kind | Content | From |
| --- | --- | --- |
| 1 | Hello, JSON | both |
| 2 | Message, JSON | both |
| 3 | Output: program (8), place (8), [time](#the-time-of-output) (8), bytes | worker |
| 4 | Input: program (8), answers (8), bytes | server |
| 5 | State: program (8), place (8), columns (2), rows (2), cell width (2), cell height (2), bytes | both |

- **The largest length is 16 MiB** (16,777,216). A sender must not send more: a server that has a larger state does not send it, and the worker keeps the one before. A reader that gets a larger length, or zero, closes the connection, because it cannot know where the next frame starts.
- **A hello or a message has at most 4 MiB of content** (4,194,304). Linux usually takes 2 MiB of arguments and environment for one program, and macOS 1 MiB, and JSON needs more bytes for some of them. A reader treats a larger one as a frame that makes no sense: JSON can take many times its size in memory.
- **Do not trust a length.** Take memory as the bytes come, not for the whole length at once.
- **A kind that you do not know**, or that only your own side may send: skip its bytes, and go on. A worker also refuses it.
- **A frame that you know and that makes no sense** (bad JSON, a missing field, too short, too much JSON): the next frame is still fine, so go on. Only a hello is different, see below. A worker refuses it. A server notes that it came, without its content.
- A sender puts at most 64 KiB of output in one frame, and the programs take turns, so that a noisy one does not delay the others.

**In JSON:**

- A **text** (path, argument, name of a process) is a string, or an array of bytes when it is not UTF-8. It has no zero byte, because the system cannot pass one.
- Keep numbers below 2^53, so that every language can read them.
- An object with one name, such as `{"code":3}`, is a choice. It has exactly that one name.

## Hello

Each side sends one hello, before anything else. The side that connected starts.

| Field | What |
| --- | --- |
| `versions` | `version`: what this side speaks. `oldest`: the oldest version that it still works with, never above `version`. |
| `role` | `server` or `worker`. Later also the app, the command line, and another server. A role can have fields of its own, next to this one. |
| `pid` | Only for the role `worker`, and always there: its process. The server needs it to show or end a worker that it cannot use. The socket cannot tell: after a [way back](#from-the-server-to-the-worker), it still names the process that is gone. |
| `machine` | Which Kea server this is, or belongs to: 32 hexadecimal digits in lower case |
| `build` | Version of the program, only to show it |

**The machine** is a random number that the server makes at its first start and keeps with its state. A worker gets it from the server that starts it. So there is one for each user, machine, and profile. A client that tries several addresses compares it with the one it knows. The system's own machine ID is not used: it is the same for each user and profile, and systemd asks programs not to send it to others.

**Close the connection** when the first frame is not a hello, when the hello makes no sense, or when a second one comes. A worker also closes it, without a hello of its own, when `machine` is not its own or `role` is not `server`.

The hello does not say what each side can do. On this link, refusals do that job. Such a field is for the link to a client.

### Do two versions fit?

| | Result | Who must act |
| --- | --- | --- |
| their `version` is below my `oldest` | too old | they must be updated |
| my `version` is below their `oldest` | too new | I must be updated |
| else | agreed on the lower `version` | nobody |

- The numbers count for one link. A change between client and server does not make a worker old.
- **A version alone never makes a server end a worker.** The server shows a worker that it cannot use.
- When they do not fit, the worker keeps the connection, sends no `programs`, and refuses everything with `version`, except `become`. So a new server can still update a worker that is too old for it.
- **Frozen in every version:** the length and the kind of a frame, and the fields of the hello, `become`, and `refused`. None of them ever changes or goes away. A new optional field is allowed. Without this, two versions that do not fit could not find that out, or solve it.

### One server at a time

A worker has one server connection. When a new one says a good hello, the worker first finishes with the old one, and only then sends its own hello and `programs`:

1. It handles every whole frame that already came on the old connection.
2. It closes the old connection.

It does step 1 also when the old connection ended by itself, such as after a crash of the server. So the list has everything that the old server asked for. No question gets two answers and no program starts twice, and two `resize`, two `become`, or two equal request numbers never meet.

## From the server to the worker

Kind 2. Each message has `ask`, its name, and `request`, a number that the server chooses. **Each gets exactly one answer with the same number**: the one in the table, or `refused`. No two requests that wait for an answer have the same number. Answers can come in any order.

When the connection ends before the answer, the next list of programs says if a `start`, `resize`, or `forget` happened. It cannot say that of a `signal`. The server never repeats one by itself, because a second `int` can do harm.

| `ask` | Fields | Answer | What it does |
| --- | --- | --- | --- |
| `start` | `program`, `command`, `args`, `folder`, `env`, `size` | `started` | Starts a program in a new terminal |
| `start_plain` | the same without `size` | `started` | Starts one without a terminal, such as Neovim. Its stdin is empty. |
| `watch` | `program`, `from`: a place | `done` | Sends the output from there, and then all that comes, on this connection |
| `resize` | `program`, `size` | `done` | Gives the terminal a new size |
| `signal` | `program`, `to`, `signal` | `done` | See [Ending a program](#ending-a-program) |
| `inspect` | `program` | `processes` | See [Is the shell idle?](#is-the-shell-idle) |
| `forget` | `program` | `done` | Forgets an ended program and its output |
| `become` | `binary`: a path | none when it works | The worker becomes this binary and keeps its programs. See below. |

- `program`: the ID of the program. In `start`, the ID that the new one gets.
- `command`: a path, or a name to find on the `PATH` in `env`. `args`: the rest, without the command.
- `folder`: an absolute path.
- `env`: pairs of name and value. A name is not empty and has no `=`, or the start is `malformed`: the sender leaves such a variable out. See [The environment](#the-environment).
- `resize` after the program ended is refused with `ended`.
- `size`: `cols` and `rows`, at least 1, and `cell_width` and `cell_height` in pixels, 0 when not known.

**Input (kind 4)** is bytes for the program to read. `answers` is a place: these bytes answer the questions that the program asked before it. 0 means that they answer nothing, because a person typed them. The worker writes the bytes and remembers `answers` in one step, so that a later server never answers twice. It takes a frame whole, or drops it whole and says `input_dropped`, also when `answers` is after the end of the output (`no_such_place`): one such place would silence every later answer. Input has no number and no other answer, because each key is one.

**State (kind 5)** is a picture of the whole terminal at a place, written as plain terminal output. The worker keeps it, drops the output before that place, and never reads it. It ignores one that is older than what it has, for a place that its output does not have, or for a program that is unknown or plain. There is no answer. A state has no time, because the server never answers a question in it.

**`become`:** the new binary first rehearses. When it takes over, the connection ends, and the next hello comes from it. When it does not, the answer is `refused`: `rehearsal` when nothing changed, or `way_back` when the old worker went on as a copy. The copy is another process, so it closes the connection after this answer, and its next hello has the new `pid`.

After `become`, the server sends nothing until the next hello, or until a refusal that is not `way_back`. It keeps typed keys until then, because what waits in a connection that ends is lost.

**End of a worker:** a new worker waits for its first program. If it has none when its server connection closes, and no new server took its place, it ends. This does not count for a `become`. When its last program is forgotten, it answers `done` and ends. A `start` that comes at that moment gets no answer, only the end of the connection. The server then starts a new worker.

## From the worker to the server

Kind 2, with `tell` as its name.

| `tell` | Fields | When |
| --- | --- | --- |
| `programs` | `project`, `programs` | Once, right after the worker's hello |
| `started` | `request`, `pid` | Answer |
| `done` | `request` | Answer |
| `processes` | `request`, `foreground` (a process group, or null when the terminal has none), `processes` (each with `pid`, `group`, `name`) | Answer |
| `refused` | `request` (null: it had none that could be read), `reason`, `why` | Answer |
| `size` | `program`, `at`, `size` | The output from this place on is for this size |
| `cut` | `program`, `from`, `to` | The output between these places is lost |
| `ended` | `program`, `exit`, `end` | The program ended, and all that it wrote is before `end` |
| `input_dropped` | `program`, `bytes`, `reason` | One frame of input did not reach the program: `input_full`, `ended`, `no_terminal`, `no_such_place`, or `no_such_program` |

- `project` is the server's name for the project, which it gave when it started the worker.
- `why` is for a person, and never repeats a value from the request.
- `size`, `cut`, output, and state go only to a server that watches the program, in the order of the output. `ended` and `input_dropped` can come at any time after the list.
- **`ended` comes after the last output.** The worker says it, and puts it in `state`, only after it took in everything that the terminal or pipe held when the program ended. `end` is the place after that. A server that watches gets all output before `end` first. More can follow when another process still has the terminal open.
- The programs come after the hello and not in it, so that a server can always read the hello, also when a newer worker describes its programs in another way.

### What `watch` sends

A second `watch` for a program replaces the first. The worker does this, in this order:

1. It sends `done`: after the last frame of the old watch, and before the first of the new one.
2. If the output at `from` is gone and there is a state for a later place, it sends the state and goes on from there.
3. If the output at the place where it is now is gone too, it sends `cut` from there to the start of the log, and goes on from there.
4. For a terminal, it sends `size`: before the first output, and again after each `cut`. A plain program has no size.
5. It sends the output, with a new `size` where it changed.

**A program waits while its watcher is slow.** The worker then stops reading, and the terminal fills. A full log drops its oldest output, but never what a connected watcher did not get yet. So output is lost only when nobody watches the program, also after the worker closed a connection that took nothing for 5 seconds.

### The time of output

The server does not answer a question that is older than 1 second, because a late answer can land in a shell as typed text. So each output frame has a time, in ms: **when the worker read its first byte.**

- A frame does not mix output that the worker read more than 250 ms apart.
- **Output that waited because the worker did not read** (a slow server, `become`) gets the time when the worker stopped reading, until the worker has caught up. It can be that old, and nobody knows better.
- The log keeps the times, also through `become` and a way back. Old output that a new server gets has its old time.

Server and worker are on one machine, so they read the same clock. It is the same for all processes, goes on through `exec`, and also counts while the machine sleeps:

| Linux | macOS |
| --- | --- |
| `CLOCK_BOOTTIME` | `CLOCK_MONOTONIC_RAW` |

So a question from before a sleep is old after it. Not `CLOCK_MONOTONIC` on Linux, which stops during a sleep. On macOS that one goes on, but it follows corrections of the system's time.

### The list of programs

Each program in `programs`:

| Field | What |
| --- | --- |
| `program`, `pid` | Its ID and its process |
| `command`, `folder` | As in its start message, so that a person can see what it is when the saved projects are lost. Never its arguments or environment: they can hold secrets. |
| `kind` | `{"terminal":{"size":…,"answered":…}}`, where the questions before `answered` have their answers. Or `"plain"`. |
| `state` | See below |
| `end` | The end of its output so far |

**Read each entry by itself.** One that you cannot read does not hide the others: keep it as "unreadable", with its ID when that can be read, and show it. A newer worker that agreed on version 1 describes its programs in the terms of version 1 where it can.

### The states of a program

| State | JSON | Next |
| --- | --- | --- |
| Running | `"running"` | one of the others |
| Ended with a code | `{"ended":{"code":0}}` | forgotten |
| Ended by a signal | `{"ended":{"signal":9}}`, the number on this system | forgotten |
| Ended, and nobody could see how | `{"ended":"unknown"}` | forgotten |

The last one is for a program that ended after an update of its worker went back. The worker is then a copy, and not the parent of its programs, so the system does not tell it. `exit` in `ended` has the same three forms.

### Reasons

| `reason` | Why |
| --- | --- |
| `unknown_message` | This version does not know the message or the kind of frame. The server does without it, or offers an update. |
| `malformed` | It knows the message, and a field is missing or wrong |
| `version` | The versions do not fit |
| `no_such_program`, `id_in_use` | About the ID |
| `running` | `forget` for a program that runs |
| `ended` | The program ended |
| `unproven` | After a way back, the worker cannot prove that the process ID is still the one of its program |
| `no_terminal` | `resize`, `inspect`, input, or the signal target `foreground`, for a plain program |
| `no_such_place` | `watch` from a place after the end of the output, or input that `answers` one |
| `folder`, `command` | The folder cannot be entered, or the command cannot be started |
| `input_full` | The program does not read, and too much waits |
| `rehearsal`, `way_back` | `become` failed |
| `system` | The system said no, for another reason |

## Decisions

### Is the shell idle?

**The worker finds the facts, and the server decides.** `inspect` gives the foreground process group of the terminal and every process in the program's session. A shell is idle when all of these are true:

1. The foreground group is the program's own (`foreground` equals its `pid`).
2. The program is the only process in the list.
3. Its name is a shell. After `exec vim`, the same process is no shell any more.

How it is known, without help from the shell:

| | Linux | macOS |
| --- | --- | --- |
| Foreground group | `tcgetpgrp` on the worker's side of the terminal | the same |
| Processes of the session | the session in `/proc/<pid>/stat` | `proc_listpids`, and `getsid` for each |

We ran bash, zsh, and fish on Linux. A program in the foreground has a group of its own. A background job, a stopped job (`Ctrl+Z`), a disowned job, and one with `nohup` are all in the session. For macOS we only read Apple's source.

**What cannot be known:**

- A loop inside the shell itself (`while true; do :; done`) looks like an idle shell.
- A process in the session need not be a job: a helper of the prompt looks the same. The pane is then hidden and not closed, which loses nothing. The names are there so that the server can learn about such helpers.
- A program that made a session of its own (`setsid`) is not in the list. Closing the terminal does not end it either.

After the program ended, `inspect` lists what is left of its session, without the program itself, and `foreground` is null.

Why the worker: only it holds the terminal, and it can keep [the process ID](#whose-process-id-is-it) from going to another program. It also needs the list for a signal to the session. Why the server decides: a rule about shells changes more often than a worker should.

### The environment

**The start message has the whole environment, and the worker adds nothing.** A server that systemd or launchd started does not have the one of your shell. So:

| Who asks | Environment |
| --- | --- |
| `kea split -- claude` in a shell on the same machine | the one of that shell, which the command line sends |
| The app, also on the same machine | the login environment of the server's machine |
| Anyone on another machine | the same. An environment never goes from one machine to another: its paths are wrong there, and its secrets do not belong there. |

- The login environment is what your login shell has. The server asks the shell for it, as Kea v1 does (`src/login_env.rs`).
- The server then sets what belongs to the new pane, such as `TERM`, and removes what belonged to the pane that asked.
- **Never log an environment, and never put a value from it in an error.** It can hold secrets. The same is true for input, output, and states.

### Ending a program

`signal` has a name, because the numbers differ between systems: `hup`, `int`, `quit`, `term`, `kill`, `cont`. `to` says which processes get it:

| `to` | Who gets it | For |
| --- | --- | --- |
| `foreground` | Every process in the foreground group of the terminal | Stopping what runs now, and keeping the shell |
| `program` | Only the process that the worker started | Asking Neovim to end, without its language servers |
| `session` | Every process in the program's session. The worker looks again until it finds no new one. | Closing a pane |

- After the program ended, `foreground` and `program` are refused with `ended`. `session` works until `forget`.
- A signal to a `foreground` or `session` that has no process is `done`.
- **"Close this pane and end its program"** sends `hup` to the `session`, then `cont` to the `session`, because a stopped process only acts on a signal when it goes on. If `ended` does not come in 2 seconds, it sends `kill` to the `session`. Then `forget`.
- Not `term`: an interactive bash ignores it.
- **A program that handles or ignores `hup` goes on** when its shell ends in time, as with any terminal window: one with `nohup`, or a server that reads its settings again on `hup`. Before `forget`, the server can see it with `inspect`, and end it with `kill` to the `session`. After `forget`, it cannot.
- What Kea does with such a program by default is a product decision for a later pull request.

### Whose process ID is it?

**The worker sees the end of a program without collecting it** (`waitid` with `WNOWAIT`), and collects it at `forget`. Until then the system gives the ID to no other process, so `inspect` and signals are safe.

**After a way back this is not so.** The worker is then not the parent, and the ID is free as soon as the program ends. It then sends a signal or lists processes only when it can prove that the ID is still its program, with a handle that it opened while it was the parent. Else it refuses with `unproven`. (For the pull request that builds it: `pidfd` on Linux, `kqueue` on macOS.)

### Smaller ones

- **The server chooses the ID of a program**, so it can save which pane it is for before the program starts. After a crash at any moment, the list of programs says if the start happened. It takes an ID above all that the worker has and all that it saved, and never one again.
- **No limit for output that is on its way, for now.** On this link the worker's log is the buffer: it reads the log only as fast as the server takes it, and the server always takes it, because its own terminal state needs every byte. The 64 KB for each stream are for the link to a client. A limit can come here without a break, because each byte has a place: a new message "I have everything before place N", and a new field in `watch` that turns it on. An old worker skips the field, and works as today.
- **A server that hangs must not stop a program.** A worker closes a connection that takes nothing for 5 seconds while output waits for it. The program then goes on, as when nobody watches.

## What a new version may do

| Change | New version? |
| --- | --- |
| A new field that is safe to skip | no |
| A new message, kind of frame, or reason, when the sender can do without it | no |
| A field where skipping it does the wrong thing | make it a new message |
| A new value in any other choice, such as a signal or a state | yes |
| Removing or renaming something, a new meaning, a new required field | yes, and the old version stays supported |
| Raising `oldest` | only when no such worker can still run |
| Changing or removing what is [frozen](#do-two-versions-fit) | never |

Each new version adds its own files with saved messages. The old ones stay, and their tests too.
