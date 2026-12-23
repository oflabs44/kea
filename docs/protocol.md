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
| 3 | Output: program (8), place (8), bytes | worker |
| 4 | Input: program (8), answers (8), bytes | server |
| 5 | State: program (8), place (8), columns (2), rows (2), cell width (2), cell height (2), bytes | both |

- **The largest length is 16 MiB** (16,777,216). A sender must not send more: a server that has a larger state does not send it, and the worker keeps the one before. A reader that gets a larger length, or zero, closes the connection, because it cannot know where the next frame starts.
- **Do not trust a length.** Take memory as the bytes come, not for the whole length at once.
- **A kind that you do not know**, or that only your own side may send: skip its bytes, and go on. A worker also refuses it.
- **A frame that you know and that makes no sense** (bad JSON, a missing field, too short): the next frame is still fine, so go on. A worker refuses it. A server notes that it came, without its content.
- A sender puts at most 64 KiB of output in one frame, and the programs take turns, so that a noisy one does not delay the others.

**In JSON:**

- A **text** (path, argument, name of a process) is a string, or an array of bytes when it is not UTF-8.
- Keep numbers below 2^53, so that every language can read them.
- An object with one name, such as `{"code":3}`, is a choice. It has exactly that one name.

## Hello

Each side sends a hello first, before anything else. The side that connected starts.

| Field | What |
| --- | --- |
| `versions` | `version`: what this side speaks. `oldest`: the oldest version that it still works with, never above `version`. |
| `role` | `server` or `worker`. Later also the app, the command line, and another server. |
| `machine` | Which Kea server this is, or belongs to: 32 hexadecimal digits in lower case |
| `build` | Version of the program, only to show it |

**The machine** is a random number that the server makes at its first start and keeps with its state. A worker gets it from the server that starts it. So there is one for each user, machine, and profile. A client that tries several addresses compares it with the one it knows. The system's own machine ID is not used: it is the same for each user and profile, and systemd asks programs not to send it to others.

### Do two versions fit?

| | Result | Who must act |
| --- | --- | --- |
| their `version` is below my `oldest` | too old | they must be updated |
| my `version` is below their `oldest` | too new | I must be updated |
| else | agreed on the lower `version` | nobody |

- The numbers count for one link. A change between client and server does not make a worker old.
- **A version alone never makes a server end a worker.** The server shows a worker that it cannot use.
- When they do not fit, the worker keeps the connection and refuses everything with `version`, except `become`. So a new server can still update a worker that is too old for it.
- **The hello, `become`, and `refused` keep their form in every version.** Without them, two versions that do not fit could not find that out, or solve it.

## From the server to the worker

Kind 2. Each message has `ask`, its name, and `request`, a number that the server chooses. **Each gets exactly one answer with the same number**: the one in the table, or `refused`. No two requests that wait for an answer have the same number. Answers can come in any order. When the connection ends first, the list of programs after the next hello says what happened.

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
- `env`: pairs of name and value. See [The environment](#the-environment).
- `size`: `cols` and `rows`, at least 1, and `cell_width` and `cell_height` in pixels, 0 when not known.

**Input (kind 4)** is bytes for the program to read. `answers` is a place: these bytes answer the questions that the program asked before it. 0 means that they answer nothing, because a person typed them. The worker writes the bytes and remembers `answers` in one step, so that a later server never answers twice. It takes a frame whole, or drops it whole and says `input_dropped`. Input has no number and no other answer, because each key is one.

**State (kind 5)** is a picture of the whole terminal at a place, written as plain terminal output. The worker keeps it, drops the output before that place, and never reads it. It ignores one that is older than what it has, or for a place that its output does not have. There is no answer.

**`become`:** the new binary first rehearses. When it takes over, the connection ends, and the next hello comes from it. When it does not, the answer is `refused`: `rehearsal` when nothing changed, or `way_back` when the old worker went on as a copy.

**End of a worker:** a new worker waits for its first program. When its last one is forgotten, it answers `done` and ends. A `start` that comes at that moment gets no answer, only the end of the connection. The server then starts a new worker.

## From the worker to the server

Kind 2, with `tell` as its name.

| `tell` | Fields | When |
| --- | --- | --- |
| `programs` | `project`, `programs` | Once, right after the worker's hello |
| `started` | `request`, `pid` | Answer |
| `done` | `request` | Answer |
| `processes` | `request`, `foreground` (a process group, or null), `processes` (each with `pid`, `group`, `name`) | Answer |
| `refused` | `request` (null: it had none that could be read), `reason`, `why` | Answer |
| `size` | `program`, `at`, `size` | The output from this place on is for this size. It always comes before the first output. |
| `cut` | `program`, `from`, `to` | The output between these places is lost |
| `ended` | `program`, `exit`, `end` | The program ended, and its output had come to `end` |
| `input_dropped` | `program`, `bytes`, `reason` | One frame of input did not reach the program: `input_full`, `ended`, `no_terminal`, or `no_such_program` |

- `project` is the server's name for the project, which it gave when it started the worker.
- `why` is for a person, and never repeats a value from the request.
- `size`, `cut`, output, and state go only to a connection that watches the program, in the order of the output. `ended` and `input_dropped` can come at any time after the list. `ended` goes to every connection. More output can follow it, when another process still has the terminal open.
- **After `watch`:** when the output from that place is gone, the worker sends the state it has, and goes on from the state's place. Without a state it sends `cut`. A second `watch` for the same program replaces the first.
- The programs come after the hello and not in it, so that a server can always read the hello, also when a newer worker describes its programs in another way.

Each program in `programs`:

| Field | What |
| --- | --- |
| `program`, `pid` | Its ID and its process |
| `kind` | `{"terminal":{"size":…,"answered":…}}`, where the questions before `answered` have their answers. Or `"plain"`. |
| `state` | See below |
| `end` | The end of its output so far |
| `ages` | Pairs of `before` and `ms`, from old to new: the output before that place is at least that old. The server does not answer questions older than 1 second. |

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
| `no_terminal` | `resize`, `inspect`, input, or the signal target `foreground`, for a plain program |
| `no_such_place` | `watch` from a place after the end of the output |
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

Why the worker: only it holds the terminal, and while it did not collect the end of a program, that process ID cannot belong to another one. It also needs the list for a signal to the session. Why the server decides: a rule about shells changes more often than a worker should.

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

- After the program ended, every signal is refused with `ended`, because its number can then belong to another session.
- **"Close this pane and end its program"** sends `hup` to the `session`, then `cont` to the `session`, because a stopped process only acts on a signal when it goes on. If `ended` does not come in 2 seconds, it sends `kill` to the `session`. Then `forget`.
- Not `term`: an interactive bash ignores it.
- A program that was started with `nohup` goes on when its shell ends in time, as with any terminal window.

### Smaller ones

- **The server chooses the ID of a program**, so it can save which pane it is for before the program starts. After a crash at any moment, the list of programs says if the start happened. It takes an ID above all that the worker has and all that it saved, and never one again.
- **No limit for output that is on its way, for now.** On this link the worker's log is the buffer: it reads the log for each connection only as fast as the server takes it, and the server always takes it, because its own terminal state needs every byte. The 64 KB for each stream are for the link to a client. A limit can come here without a break, because each byte has a place: a new message "I have everything before place N", and a new field in `watch` that turns it on. An old worker skips the field, and works as today.
- **A server that hangs must not stop a program.** A worker closes a connection that takes nothing for 5 seconds while output waits for it. The program then goes on, and the log drops its oldest output.

## What a new version may do

| Change | New version? |
| --- | --- |
| A new field that is safe to skip | no |
| A new message, kind of frame, or reason, when the sender can do without it | no |
| A field where skipping it does the wrong thing | make it a new message |
| A new value in another choice, such as a signal or a state | yes |
| Removing or renaming something, a new meaning, a new required field | yes, and the old version stays supported |
| Raising `oldest` | only when no such worker can still run |
| Another form for frames, the hello, `become`, or `refused` | never |

Each new version adds its own files with saved messages. The old ones stay, and their tests too.
