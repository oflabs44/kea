# The protocol

What goes over a connection, for someone who writes one side of it in any language. There are two links, with the same frames and messages: between a server and a worker, and [between a client and a server](#the-link-to-a-client). What is said about a worker counts for the first link. The section on the second one says what differs there.

**Compatibility promise:** it holds since the end of milestone B, 24 December 2026. Version 1 changes only as [a new version may](#what-a-new-version-may-do).

Examples of every message, as they are on the wire: `crates/kea-protocol/tests/protocol/`.

A worker listens on the Unix socket `socket` in its state folder. The lock on that folder also protects the socket, so two workers can never take each other's. The path of a socket has a limit of the system (107 bytes on Linux, 103 on macOS). With a longer one, the worker does not start, and says so.

## Frames

| Bytes | What |
| --- | --- |
| 4 | Length of what follows, the kind included. Big-endian, like every number outside JSON. |
| 1 | Kind |
| the rest | Content |

| Kind | Content | From |
| --- | --- | --- |
| 1 | Hello, JSON | both |
| 2 | [Message](#messages), one JSON-RPC 2.0 object | both |
| 3 | Output: program (8), place (8), [time](#the-time-of-output) (8), bytes | worker |
| 4 | Input: program (8), answers (8), bytes | server |
| 5 | State: program (8), place (8), columns (2), rows (2), cell width (2), cell height (2), bytes | both |

- **The largest length is 16 MiB** (16,777,216). A sender must not send more: a server that has a larger state does not send it, and the worker keeps the one before. A reader that gets a larger length, or zero, closes the connection, because it cannot know where the next frame starts.
- **A hello or a message has at most 4 MiB of content** (4,194,304). Linux usually takes 2 MiB of arguments and environment for one program, and macOS 1 MiB, and JSON needs more bytes for some of them. A reader treats a larger one as a frame that makes no sense: JSON can take many times its size in memory.
- **Do not trust a length.** Take memory as the bytes come, not for the whole length at once.
- **A kind that you do not know**, or that only your own side may send: skip its bytes, and go on. A worker also refuses it.
- **A frame that you know and that makes no sense** (bad JSON, a missing field, too short, too much JSON): the next frame is still fine, so go on. Only a hello is different, see below. A worker refuses it. A server never answers: it notes that the frame came, without its content.
- A sender puts at most 64 KiB of output in one frame, and the programs take turns, so that a noisy one does not delay the others.

**In JSON:**

- A **text** (path, argument, name of a process) is a string, or an array of bytes when it is not UTF-8. It has no zero byte, because the system cannot pass one.
- Keep numbers below 2^53, so that every language can read them.
- An object with one name, such as `{"code":3}`, is a choice. It has exactly that one name.

## Messages

The content of a message frame is one object of [JSON-RPC 2.0](https://www.jsonrpc.org/specification). [Decision 5](decisions/5-json-rpc.md) says why.

```text
request        {"jsonrpc":"2.0","id":12,"method":"forget","params":{"program":7}}
result         {"jsonrpc":"2.0","id":12,"result":{}}
error          {"jsonrpc":"2.0","id":12,"error":{"code":4,"message":"for a person","data":{"reason":"running"}}}
notification   {"jsonrpc":"2.0","method":"cut","params":{"program":7,"from":10,"to":4096}}
```

- `"jsonrpc":"2.0"` is always there. A message without it is an invalid request.
- **`id`** is a whole number from 0 on. Any other one (a string, null, a fraction, a negative number) is an invalid request, and nothing is done. The standard also allows strings. On this link only Kea's own server asks, and it counts. The link to a client takes strings too, because many libraries send them.
- **`params`** is an object with the fields by name. An array is refused, because a field by its position cannot be skipped or added.
- **A response has `result` or `error`**, never both. A `result` is always an object, `{}` when there is nothing to say, so that it can get fields. Only the request says what is in it.
- **An error** goes by its `code`, see [Reasons](#reasons). `data` has the same as a name, for a person who reads along, and sometimes a [`cause`](#reasons). `message` is for a person too, and never repeats a value from the request. `id` is null when the refused frame had no `id` that could be read, or was no message at all.
- **A notification** has no `id`, and never gets an answer, also not an error. So a request that lost its `id` is not done, and nobody says so.
- **No batches.** A frame already holds one message, and several can go out in one write. An array of any length is an invalid request: a worker answers it with one error with `id` null, and does nothing that is in it.
- **Names of methods** are lower case with `_`. Here they have no prefix, because a connection is one link and this link has one subject: programs. A link with several groups puts the group in front, such as `commands.list`. No name starts with `rpc.`, which the standard keeps for itself.
- Other fields are skipped, in the envelope too.

JSON-RPC says nothing about frames, bytes of a terminal, places, times, or versions. These are Kea's own.

## Hello

Each side sends one hello, before anything else. The side that connected starts.

| Field | What |
| --- | --- |
| `versions` | `version`: what this side speaks. `oldest`: the oldest version that it still works with, never above `version`. |
| `role` | `server` or `worker`. A client has [others](#hello-of-a-client). A role can have fields of its own, next to this one. |
| `pid` | Only for the role `worker`, and always there: its process. The server needs it to show or end a worker that it cannot use. The socket cannot tell: after a [way back](#from-the-server-to-the-worker), it still names the process that is gone. |
| `machine` | Which Kea server this is, or belongs to: 32 hexadecimal digits in lower case |
| `build` | Version of the program, only to show it |

**The machine** is a random number that the server makes at its first start and keeps with its state. A worker gets it from the server that starts it. So there is one for each user, machine, and profile. A client that tries several addresses compares it with the one it knows. The system's own machine ID is not used: it is the same for each user and profile, and systemd asks programs not to send it to others.

The hello has its own kind of frame and is not a JSON-RPC request: both sides send one, nobody answers it, and it must be readable for ever, also if the messages change.

**Close the connection** when the first frame is not a hello, when the hello makes no sense, or when a second one comes. A worker also closes it, without a hello of its own, when `machine` is not its own or `role` is not `server`, or when no whole hello came in 5 seconds. Only 8 connections can wait without a hello: one more closes the oldest, so that silent ones cannot keep a server out.

The hello does not say what each side can do. Refusals do that job, and `commands.list` for a client.

### Do two versions fit?

| | Result | Who must act |
| --- | --- | --- |
| their `version` is below my `oldest` | too old | they must be updated |
| my `version` is below their `oldest` | too new | I must be updated |
| else | agreed on the lower `version` | nobody |

- The numbers count for one link. A change between client and server does not make a worker old.
- **A version alone never makes a server end a worker.** The server shows a worker that it cannot use.
- When they do not fit, the worker keeps the connection, sends no `programs`, and refuses everything with `version`, also input and a state, except `become`. So a new server can still update a worker that is too old for it.
- **Frozen in every version:** the length and the kind of a frame, and the fields of the hello, the request `become`, and an error with its codes, both with their JSON-RPC envelope. None of them ever changes or goes away. A new optional field is allowed. Without this, two versions that do not fit could not find that out, or solve it.

### One server at a time

A worker has one server connection. When a new one says a good hello, the worker first finishes with the old one, and only then sends its own hello and `programs`:

1. It handles every whole frame that already came on the old connection.
2. It closes the old connection.

It does step 1 also when the old connection ended by itself, such as after a crash of the server. So the list has everything that the old server asked for. No question gets two answers and no program starts twice, and two `resize`, two `become`, or two equal request numbers never meet.

## From the server to the worker

Requests, with an `id` that the server chooses. **Each gets exactly one answer with the same `id`**: the result in the table, or an error. In this document, *refused* means an error. No two requests that wait for an answer have the same number. Answers can come in any order.

When the connection ends before the answer, the next list of programs says if a `start`, `resize`, or `forget` happened. It cannot say that of a `signal`. The server never repeats one by itself, because a second `int` can do harm.

| `method` | `params` | `result` | What it does |
| --- | --- | --- | --- |
| `start` | `program`, `command`, `args`, `folder`, `env`, `size` | `pid` | Starts a program in a new terminal |
| `start_plain` | the same without `size` | `pid` | Starts one without a terminal, such as Neovim. Its stdin is empty. |
| `watch` | `program`, `from`: a place, `window`: a number above 0, optional | `{}` | Sends the output from there, and then all that comes, on this connection. See [The window](#the-window) |
| `resize` | `program`, `size` | `{}` | Gives the terminal a new size |
| `signal` | `program`, `to`, `signal` | `{}` | See [Ending a program](#ending-a-program) |
| `inspect` | `program` | `foreground` (a process group, or null when there is none), `line_mode` (true or false, left out when there is none), `processes` (each with `pid`, `group`, `name`) | What the program has running, see [Is the shell idle?](#is-the-shell-idle) |
| `forget` | `program` | `{}` | Forgets an ended program and its output |
| `become` | `binary`: an absolute path | none when it works | The worker becomes this binary and keeps its programs. See below. |

- `program`: the ID of the program. In `start`, the ID that the new one gets.
- `command`: a path, or a name to find on the `PATH` in `env`. `args`: the rest, without the command.
- `folder`: an absolute path, or the start is refused with `invalid_params`.
- The number of programs has a limit, because the system limits the open files of a process: about 500 with a terminal, or fewer when the hard limit of the system is lower. A start above it is refused with `system`. The worker raises only its own soft limit. A program gets the limits that the worker was started with.
- `env`: pairs of name and value. A name is not empty and has no `=`, or the start is refused with `invalid_params`: the sender leaves such a variable out. See [The environment](#the-environment).
- `resize` after the program ended is refused with `ended`.
- `size`: `cols` and `rows`, at least 1, and `cell_width` and `cell_height` in pixels, 0 when not known.

**One notification: `taken`**, with `program` and `at`: the server is done with everything of the program before this place. It opens [the window](#the-window) again. The worker skips every other notification.

**Input (kind 4)** is bytes for the program to read. `answers` is a place: these bytes answer the questions that the program asked before it. 0 means that they answer nothing, because a person typed them. The worker writes the bytes and remembers `answers` in one step, so that a later server never answers twice. It takes a frame whole, or drops it whole and says `input_dropped`, also when `answers` is after the end of the output (`no_such_place`): one such place would silence every later answer. When the program ends while input still waits for it, one `input_dropped` has the bytes of all that waited. Input for a program that closed its terminal waits there, until a process opens it again. Input has no number and no other answer, because each key is one.

**State (kind 5)** is a picture of the whole terminal at a place, written as plain terminal output. The worker keeps it, drops the output before that place, and never reads it. It ignores one that is older than what it has, for a place that its output does not have, or for a program that is unknown or plain. There is no answer. A state has no time, because the server never answers a question in it.

**`become`:** the new binary first rehearses. When it takes over, the connection ends, and the next hello comes from it. When it does not, the answer is an error: `rehearsal` when nothing changed, or `way_back` when the old worker went on as a copy. The copy is another process, so it closes the connection after this answer, and its next hello has the new `pid`. [The hand-over](#the-hand-over) says how it works.

- A path that is not absolute is refused with `invalid_params`.
- **The answer can take a little more than 2 minutes:** the rehearsal and the take-over have [60 seconds each](#how-long-it-may-take). The programs wait so long, and the server must wait longer. Usually it is far below one second.
- Nothing stops a `become` that began, also not the end of its connection. A server that connects meanwhile waits, and then gets the hello of the worker that goes on. One that connected before and is not the server yet is closed when the new binary takes over.
- After a way back, a new `become` is possible.

**A `become` that works has no response**, although JSON-RPC wants one for each request. The end of the connection takes its place, and the next hello confirms it: the same `pid`, and the `versions` of the new binary. The new binary cannot answer on the old connection, because the first thing it says must be a hello, and the server may not share a version with the old worker. It cannot be a notification either, because a refusal needs the `id`. When a connection ends, a JSON-RPC client has to give up its open requests anyway.

After `become`, the server sends nothing until the next hello, or until a refusal that is not `way_back`. It keeps typed keys until then, because what waits in a connection that ends is lost.

**End of a worker:** a new worker waits 10 seconds for its first server, and then for its first program. If no server comes, or if it has no program when its server connection closes and no new server took its place, it ends. A server that comes too late starts a new one: nothing is lost. This does not count for a `become`. When its last program is forgotten, it sends the result of that `forget` and ends. A `start` that comes at that moment gets no answer, only the end of the connection. The server then starts a new worker.

## From the worker to the server

The answers to requests, and these notifications:

| `method` | `params` | When |
| --- | --- | --- |
| `programs` | `project`, `programs` | Once, right after the worker's hello |
| `size` | `program`, `at`, `size` | The output from this place on is for this size |
| `cut` | `program`, `from`, `to` | The output between these places is lost |
| `ended` | `program`, `exit`, `end` | The program ended, and all that it wrote is before `end` |
| `input_dropped` | `program`, `bytes`, `reason` | Input did not reach the program: `input_full`, `ended`, `no_terminal`, `no_such_place`, or `no_such_program` |

- `project` is the server's name for the project, which it gave when it started the worker.
- `reason` is the name of a [reason](#reasons).
- A worker sends no requests in this version.
- An answer that makes no sense, such as one with a result and an error, still ends the request with its `id`. The server then does not know if it was done, as when the connection ends.
- `size`, `cut`, output, and state go only to a server that watches the program, in the order of the output. `ended` and `input_dropped` can come at any time after the list.
- **`ended` comes after the last output.** The worker says it, and puts it in `state`, only after it took in everything that the terminal or pipe held when the program ended. `end` is the place after that. A server that watches gets all output before `end` first. More can follow when another process still has the terminal open. Between the end of the process and `ended`, the program is still `running` in the list and for `forget`, but input and `resize` are already refused with `ended`.
- The programs come after the hello and not in it, so that a server can always read the hello, also when a newer worker describes its programs in another way.

### What `watch` sends

A second `watch` for a program replaces the first. The worker does this, in this order:

1. It sends the result `{}`: after the last frame of the old watch, and before the first of the new one.
2. If the output at `from` is gone and there is a state for a later place, it sends the state and goes on from there.
3. If the output at the place where it is now is gone too, it sends `cut` from there to the start of the log, and goes on from there.
4. For a terminal, it sends `size`: before the first output, also after a state, and again after each `cut`. It does not wait for output to do so. A plain program has no size.
5. It sends the output, with a new `size` where it changed.

**A program waits while its watcher is slow.** The worker then stops reading, and the terminal fills. A full log drops its oldest output, but never what a connected watcher did not get yet. So output is lost only when nobody watches the program, also after the worker closed a connection that took nothing for 5 seconds.

**What a program wrote last is not lost when it ends while it waits.** Linux keeps it. macOS drops it 0.6 seconds after the last process closed the terminal, so the worker keeps the program's side open too, on both systems. On macOS, such a program then ends only when the worker has read everything. If `Ctrl+S` holds its output, `kill` lets the output go on, so that it can end.

#### The window

**With `window`, at most so many bytes of the program are on their way.** They count from the last `taken`, or from `from` before the first one. So a program whose output costs the server a lot does not fill the connection, and the others go past it. Without this, a key next to three such programs in the same project took 0.7 seconds.

- Counted are places. A state and a `cut` move the place too, so the server says `taken` for them as for output. A place that the worker did not send yet, or that is before the last one, is ignored.
- **While the window is closed, nothing of this program goes out:** no output, state, `size`, `cut`, or `ended`, because their order counts. Everything else goes on: other programs, input, and the answers to all requests, also those about this program.
- **The program waits then**, as with any slow server. Nothing is cut, and the worker keeps at most 256 KiB that the server did not get.
- **But not for ever.** When the window is closed for 5 seconds and the server does not get on, the program goes on. It gets on when it takes 16 KiB more, or all that it got. One byte now and then does not count, and neither does a new `watch`. The log then drops its oldest output above 8 MiB, and the server gets a `cut` when it says `taken` again. It is the same limit as for a connection that takes nothing. So a server with a bug, or one that is far too busy, stops no program.
- **A window belongs to its `watch`.** It ends with the connection, and it is not in [the hand-over](#the-hand-over). After an update, the server asks for a new one, from the last place that it has. So no byte is lost or doubled.
- **Without `window`, all goes out that the connection takes**, as it was before. An older worker skips the field and `taken`, and does the same. The server then stops reading the connection while it has 64 KiB of one program to do, and all programs of that worker wait.

Kea's server asks for 64 KiB, and says `taken` after each 16 KiB that its screen has. When somebody ends a program, it says so at once, and that screen gets nothing more: `ended` comes after the output, and among costly floods it would come seconds later.

### The time of output

The server does not answer a question that is older than 1 second, because a late answer can land in a shell as typed text. So each output frame has a time, in ms: **when the worker read its first byte.**

- A frame does not mix output that the worker read more than 250 ms apart. The worker keeps one time for such a piece, and a frame that starts inside it has the time of the piece. So a time can be up to 250 ms before the read, and never after it.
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

A refusal has one of these. The numbers below zero are from the standard, which keeps -32768 to -32000 for itself. Kea's own count up from 1, and from 100 on the [link to a client](#reasons-on-this-link). A number never gets another meaning.

| `code` | `reason` | Why |
| --- | --- | --- |
| -32700 | `parse_error` | The message is not JSON |
| -32600 | `invalid_request` | It is JSON and no request, or it is too long, or another frame makes no sense |
| -32601 | `unknown_message` | This version does not know the method or the kind of frame. The server does without it, or offers an update. |
| -32602 | `invalid_params` | It knows the method, and a field is missing or wrong |
| 1 | `version` | The versions do not fit |
| 2 | `no_such_program` | About the ID |
| 3 | `id_in_use` | About the ID |
| 4 | `running` | `forget` for a program that runs |
| 5 | `ended` | The program ended |
| 6 | `no_terminal` | `resize`, input, or the signal target `foreground`, for a plain program. For a client: the pane has no terminal |
| 7 | `no_such_place` | `watch` from a place after the end of the output, or input that `answers` one |
| 8 | `folder` | The folder cannot be entered |
| 9 | `command` | The command cannot be started |
| 10 | `input_full` | The program does not read, and too much waits |
| 11 | `rehearsal` | `become` failed, and nothing changed |
| 12 | `way_back` | `become` failed, and the old worker went on as a copy |
| 13 | `unproven` | After a way back, the worker cannot prove that the process ID is still the one of its program |
| 14 | `system` | The system said no, for another reason |

A code that you do not know is a refusal like any other.

**`data` can also have a `cause`:** one word more about the reason, so that nobody has to read the `message` to know it. There is one so far, with `command`: `"cause":"not_found"`, when the machine does not have the program. The server gives it to its client as it came from the worker. An older worker or server does not say it, and an older client skips it. Skip one that you do not know.

## Decisions

### Is the shell idle?

**The worker finds the facts, and the server decides.** `inspect` gives the foreground process group of the terminal, if the terminal is in line mode, and every process in the program's session. A shell is idle when all of these are true:

1. The foreground group is the program's own (`foreground` equals its `pid`).
2. The program is the only process in the list.
3. Its name is a shell. After `exec vim`, the same process is no shell any more.
4. It was started to be typed into: a shell with no arguments, or only `-l`, `-i`, or `--login`. The pane keeps this as `interactive`. A script that waits, or that uses only what is in the shell, looks like an idle shell in the other three (tried with `bash -c`), and closing its pane would end it.
5. The terminal is not in line mode (`line_mode` is false). In line mode (`ICANON`), the terminal collects a whole line before a program can read it. A shell that edits its line turns this off at its prompt, and on again for what it runs. So a loop that somebody typed, or `read`, is not idle, also when only the shell itself runs. An answer without `line_mode` counts as line mode.

The server asks twice: when somebody closes the pane, and again just before the hang-up, because the wish goes to the disk in between. When the shell is not idle any more, it goes on, and the pane is hidden.

The shells: `ash`, `bash`, `csh`, `dash`, `elvish`, `fish`, `ksh`, `ksh93`, `mksh`, `nu`, `pwsh`, `sh`, `tcsh`, `yash`, `zsh`. Another one is never idle. The list and the rule are in `crates/kea-server/src/shell.rs`. When the worker does not answer in 5 seconds, the shell is not idle.

How it is known, without help from the shell:

| | Linux | macOS |
| --- | --- | --- |
| Foreground group | `tcgetpgrp` on the worker's side of the terminal | the same |
| Line mode | `ICANON` of `tcgetattr` on the worker's side of the terminal | the same |
| Processes of the session | the session in `/proc/<pid>/stat` | `proc_listpids`, and `getsid` for each |

Line mode was tried on Linux with bash, `sh` (a bash), and fish, and not on macOS or with zsh. We ran bash, zsh, and fish on Linux for the rest. A program in the foreground has a group of its own. A background job, a stopped job (`Ctrl+Z`), a disowned job, and one with `nohup` are all in the session. For macOS we only read Apple's source.

**What cannot be known:**

- A shell that does not edit its line, such as `dash` or a bash with `set +o emacs`, is in line mode at its prompt too. Its pane is always hidden and never ends by a close.
- A command inside the shell that turns line mode off itself, such as `read -e` or `read -n 1` in bash, looks like an idle shell. So does a shell after `stty -icanon`, for all that it does without another program.
- What starts in the moment between the second question and the hang-up is lost.
- A process in the session need not be a job: a helper of the prompt looks the same. The pane is then hidden and not closed, which loses nothing. The names are there so that the server can learn about such helpers.
- A program that made a session of its own (`setsid`) is not in the list. Closing the terminal does not end it either.

After the program ended, `inspect` lists what is left of its session, without the program itself, and `foreground` is null. A process that ended, and that its parent did not collect yet, is never in the list.

**For a plain program**, `inspect` gives the same list, and `foreground` is always null. So the server can see language servers that outlive their Neovim.

Why the worker: only it holds the terminal, and it can keep [the process ID](#whose-process-id-is-it) from going to another program. It also needs the list for a signal to the session. Why the server decides: a rule about shells changes more often than a worker should.

### The environment

**The start message has the whole environment, and the worker adds nothing.** It has four layers, and a later one wins:

1. **The login environment**, for every program, whoever starts it.
2. **The variables of the person for every pane**, from `[env]` in the settings file of the server's machine. The server reads it at each start of a program. When it is wrong, the last good ones stay, and a [notice](#methods) says why. They are only in the memory of the server: after a restart with a wrong file, there are none. A notice also names each variable there that belongs to layer 4, which no program gets. [Agents in Kea](agents.md#variables-for-every-pane) has the rules.
3. **What somebody gives on purpose:** `--env NAME` passes the value that the variable has where the command runs, and `--env NAME=VALUE` sets one. Both can come more than once. The command line sends nothing else of its environment.
4. **What belongs to the new pane**, such as `TERM`, `KEA_PANE`, `KEA_BIN`, and `KEA_GUIDE`. The folder of `KEA_BIN` goes first on the `PATH`. The server also takes out what belongs to another terminal, editor, or service, such as `TMUX`. So `--env` cannot set these: a command that gives one, such as `TERM` or a name that starts with `KEA_`, is refused with `invalid_params` and the name, and nothing starts.

Why not the environment of the caller: a program that an agent started got all of the agent's variables. One was an API key, and another one makes a new Claude take itself for a child of the first.

**The price:** a virtual environment or direnv of the calling shell does not reach the new pane. A shell in the new pane sets its own up, and `--env` is the way for single values.

**The login environment** is what your login shell has. The server runs that shell when it starts (`-l -i -c`), with no terminal and an empty input, and keeps a good result until the server ends. A program that comes before the first result waits for it.

- The shell is killed after its answer, if it still runs, and what its startup files started stays. When the server ends during the read, the shell and all that it started are killed.
- When the read takes more than 5 seconds or fails, or there is no `PATH` in the result, programs get what the shell would have started with. The answer to the command that starts such a program says so in a [notice](#methods), with the reason, and `server.show` says why too.
- After a failure, the next program that starts lets the server read it again, in the background: no program waits for that. A later read may take 3 minutes, because startup files can wait for a person, such as for a yes in a password manager. It begins 5 seconds after the first failure at the earliest, 30 seconds after the second, and 5 minutes after each other one. The environment variable `KEA_LOGIN_LIMIT` of the server, in milliseconds, makes the first 5 seconds shorter, and the other times in proportion. It is only for tests.
- When Kea itself looks for a program (`nvim`, `git` for the picker, or one in a line of a plugin) and the short environment lacks it, it waits up to 20 seconds more for a later read, if one can begin in that time. If there is none, the error says that the login environment could not be read, and never that the program is not on your `PATH`.
- A Neovim that began with the short environment gets the rest as soon as a later read has it, and then starts the language servers that it did not find. What your setup changed since stays. The folders `XDG_…_HOME` stay too, because Neovim has its files there already. Other programs keep what they began with.
- The shell starts with only eleven variables of whoever started the server, such as `HOME`, `SHELL`, and `XDG_RUNTIME_DIR`. It makes no difference if a command started the server or if you ran `kea serve` by hand. A server in systemd also gives what systemd has for the user's services, such as `WAYLAND_DISPLAY`.

- **Never log an environment, and never put a value from it in an error.** It can hold secrets. The same is true for input, output, and states.

### Ending a program

`signal` has a name, because the numbers differ between systems: `hup`, `int`, `quit`, `term`, `kill`, `cont`. `to` says which processes get it:

| `to` | Who gets it | For |
| --- | --- | --- |
| `foreground` | Every process in the foreground group of the terminal | Stopping what runs now, and keeping the shell |
| `program` | Only the process that the worker started | Asking Neovim to end, without its language servers |
| `session` | Every process in the program's session. The worker looks again until it finds no new one. Done means that every process that it saw got the signal, not that none is left. | Closing a pane |

- **`foreground` is a group only while a process of the session is in it.** Linux still names a group whose processes are all gone, and its number can then belong to a stranger. `inspect` gives null for it, and a signal reaches nobody.
- After the program ended, `foreground` and `program` are refused with `ended`. `session` works until `forget`.
- A signal to a `foreground` or `session` that has no process counts as done, with the result `{}`.
- **"Close this pane and end its program"** sends `hup` to the `session`, then `cont` to the `session`, because a stopped process only acts on a signal when it goes on. Then it waits up to 5 seconds until `ended` came and `inspect` shows nothing in the session, and [kills what is left](#kill-until-nothing-is-left). Then `forget`.
- Not `term`: an interactive bash ignores it.
- **A program that handles or ignores `hup`**, such as one with `nohup`, or a server that reads its settings again on `hup`, goes on without its shell, as with any terminal window. `pane.end` kills it too, after the 5 seconds (decided by Oladayo). `pane.close` and `pane.hide` keep it. What left the session, such as a container or a service, is not touched.

#### Kill until nothing is left

One `kill` to the `session` can miss a process. So the server repeats two requests: `kill` to the `session`, then `inspect`. It stops when the list is empty, and only then sends `forget`, once `ended` came.

- **Why the worker cannot do it alone:** a process that is being made is in no list. On macOS, a `kill` can come while a program is starting another one. The program ends only after that, and the new process shows up when the worker has already looked for the last time. To be sure, the worker would have to wait, and all its programs with it. On Linux, `kill` also stops a start that is not finished.
- **The limit:** 40 rounds with 50 ms between them, so about 2 seconds. Usually one or two rounds are enough. A process that is still there after 2 seconds hangs in the system, such as on a dead network drive, or new ones come faster than the server can end them. More rounds help with neither.
- **At the limit**, the server counts the program of the pane as ended, and reports each process that is left, with its `pid` and `name`, so that a person can see it. It does not hunt it for ever. Then it sends `forget`. If the program itself is what is left, the worker refuses that with `running`, and the server sends it again when `ended` comes.

### Whose process ID is it?

**The worker sees the end of a program without collecting it** (`waitid` with `WNOWAIT`), and collects it at `forget`. Until then the system gives the ID to no other process, so `inspect` and signals are safe.

**After a way back this is not so.** The worker is then not the parent, and the ID is free as soon as the program ends. It then sends a signal or lists processes only when it can prove that the ID is still its program. Else it refuses with `unproven`.

- **The proof is a number that the system gives a process once**, read while the worker was the parent. It stays the same through `exec`, and can be read for a process of another user too.

| Linux | macOS |
| --- | --- |
| When it started: field 22 of `/proc/<pid>/stat`, in steps of 10 ms. An ID comes back only after all others, so two processes with the same ID never have the same time. | Its unique identifier: `proc_pidinfo` with `PROC_PIDUNIQIDENTIFIERINFO` (17). Apple never uses one twice. We did not test that. |

- **On macOS, the number does not say that the program runs:** it is also there for one that ended and was not collected. So the worker first asks for the state, with `PROC_PIDT_SHORTBSDINFO`. The argument of both is 1, so that they also find a program that ends and waits until its output is read.
- The worker checks it right before each signal, and right after it made a list. A program without this number is never proven.
- **A gap stays:** between the check and the signal, the program can end and its ID go to another process. It is a very short time, and the IDs would have to come round in it. On Linux, `pidfd_send_signal` can close it later.
- A signal to the `session` looks for new processes only while the program itself lives.
- Why not a handle (`pidfd`, `kqueue`): a `kqueue` goes through neither `fork` nor `exec`, so a second update could not keep the proof on macOS. A number goes through both, and through the hand-over.
- `foreground` and `program` are refused with `ended` after the end, as always. So `unproven` comes for `session` and `inspect` then.
- Nothing tells the worker about the end of such a program, so it looks once a second. `ended` can come that much later.
- **A program of another user**, such as `sudo`, or `top` on macOS, has a proof like any other. If the worker may send it a signal is another question, and the system decides it. When it says no, the answer is `system` and the process did not get the signal: before an update, after it, and after a way back. A signal to the `session` is refused only when no process got it.
- When the worker cannot read this number for a program that runs, it refuses `become` with `rehearsal`, because it could not go back.

### Smaller ones

- **The server chooses the ID of a program**, so it can save which pane it is for before the program starts. After a crash at any moment, the list of programs says if the start happened. It takes an ID above all that the worker has and all that it saved, and never one again. An ID above 2^52 in the list of a worker is none that a server gave: the server does not follow it, and shows the entry as unreadable, or one broken worker could use up all numbers.
- **The limit for output that is on its way** came later, as a field that is safe to skip and a notification: [the window](#the-window).
- **A server that hangs must not stop a program.** A worker closes a connection that takes nothing for 5 seconds while output waits for it. The program then goes on, as when nobody watches.
- **A server that asks and does not read** cannot fill the worker's memory: while more than 32 MiB wait for it, the worker does not read what it says.
- **Many requests at once** do not stop the programs: after about 10 ms of requests, or 64 KiB of answers, the programs get their turn. Then one frame of output goes behind the answers, also when a lot waits for the server already. In the same way, the worker listens again after it sent for 10 ms. Only what an old connection still holds when it closes is done in one go.

### Known limits

- **A folder on a dead network mount can stop a worker**, and so the output of all programs of the project, until the system gives up: a `start` waits until the system has entered the folder and started the command. To solve before remote folders.

## The hand-over

What a worker gives to the binary that takes its place. It never goes to a server. It is a contract of its own, because the two binaries can be of any age, and it has its own versions. The old binary does nearly all of the work, so a mistake in it stays until that worker ends.

**The worker runs `<binary> worker --hand-over <number>`.** The number is an open descriptor: one end of a connection that no other process has (`socketpair`). This command line never changes.

1. **Rehearsal.** The worker runs the binary in a child, and gives it everything. The binary takes it, and says `ready`. The worker compares that with what it has, and ends the child.
2. **Take-over.** The worker makes a copy of itself (`fork`), and becomes the binary (`exec`). So the process stays the same, and is still the parent of its programs. The copy gives it everything again, compares its `ready`, says `go`, and ends.
3. **Way back.** When the binary ends, gives a wrong answer, or is [too slow](#how-long-it-may-take), the copy ends it and goes on as the worker.

- **The binary cannot tell the rehearsal from the take-over.** It must touch nothing before `go`: no output, no program, not the socket. When the connection ends without `go`, it ends.
- After `go`, there is no way back: the new binary reads output, and the copy would not have it.

### How long it may take

The programs stand still meanwhile, and the worker hears nobody. So there are two limits, each for the rehearsal and again for the take-over:

- **5 seconds without progress:** the binary takes nothing and says nothing. This finds one that hangs.
- **60 seconds for all of it,** also when it makes progress all the time.

20 programs with full logs take about 0.15 seconds together. The environment variable `KEA_UPDATE_LIMIT` of the worker makes the 60 seconds shorter, never longer. It is only for tests.

### What can still go wrong

- **Until `go`, both processes of the take-over are needed.** When the copy dies before it said `go`, the new binary does not have everything, or does not know that it is the worker. It ends, and **every program of the project ends with it.** The death of the new binary costs only the exit codes.
- **This is most likely when memory runs out,** because an update needs room for a second copy of the logs and the states. With 20 full logs and 75 MB of states, the worker went from 209 MB to a peak of 430 MB. So the server [looks at the free memory first](#what-the-server-must-do), and updates one worker at a time.
- **After `go`,** a crash of the new binary ends every program, as any crash of a worker does.
- **What a bad binary started:** the rehearsal has a process group of its own, and the worker ends the whole group. A process that left the group lives on, and so does one that was started in the take-over. It can have the lock and the terminals open. Then the project gets no new worker until that process ends. A real `kea` starts nothing before `go`.

### What it holds

The frames of this document, with other messages, in this order:

| | Content |
| --- | --- |
| `worker` | `versions` (of the hand-over), `state`, `project`, `machine`, `listener`, `lock`, and `files`: the limits for open files that a program gets |
| for each program: `program` | The fields of [the list](#the-list-of-programs), and `output`, `theirs`, `start`, `since`, `tie` |
| State (kind 5) | The state, if there is one |
| `size`, Output (kind 3) | The log from `start` on, as after a `watch` |
| Input (kind 4) | What the program did not take yet. `answers` is 0. |
| `whole` | That was everything |

The binary answers with `ready`: each program with the end of its output. Then comes `go`, with the process ID of the copy, which the new worker collects.

- `theirs` is the program's side of its terminal, and null for a plain program. It is open at every moment of an update, or macOS could drop output that waits: [see here](#what-watch-sends).
- `listener`, `lock`, `output`, and `theirs` are the numbers of descriptors that stay open. **Nothing else stays open.** Once the binary has them, it marks everything that it has open as close-on-exec, also what it was not told about, so no program gets any of it. The lock and the socket are never free, also not for a moment: a server that connects at any time waits in the same queue.
- `since` is the time when the worker stopped reading: [the time of output](#the-time-of-output) that waited.
- `end` of an ended program is the place where it ended. The log can go on after it, when another process still wrote.
- `tie` is `"child"`, or `{"adopted":{"started":…}}` after a way back: [the proof](#whose-process-id-is-it), or null when the program had ended by then. `started` is a number that the system gives a process once. A binary compares it only with what the same system says, and reads nothing else in it.
- A program that ended, and still has output in the system, is read to its end first. So each one runs or is ended.

### When the two do not know the same

- **A field, message, or kind of frame that one side does not know:** it skips it. So a new one must be safe to skip, as on the link to a server. This holds in both directions: before `ready`, a newer binary may say something that the old worker does not know, such as how far it is. That starts the 5 seconds again, but not the 60.
- **Any other change raises the version.** The two versions fit by [the same rule](#do-two-versions-fit). When they do not, the binary ends, and the worker refuses `become` with `rehearsal`.
- A new binary must read what each older one gives, as long as such a worker can still run.
- Saved messages: `crates/kea-protocol/tests/protocol/hand-over-1.txt`.

**It holds output, input, and states, so it is as secret as they are.** It is in no file and has no name, so no other process can open it, and an error about it never repeats what is in it.

### What the server must do

For whoever writes the server's side of an update:

1. **Each version of `kea` has a path of its own.** Never overwrite or remove a file that a worker may be told to become. Write a new one beside it, and then rename it.
2. **Send `become` only when it is needed,** to one worker at a time, and only when there is enough free memory for a second copy of its logs and states.
3. **Wait for the answers to open requests first.** When the update works, the ones on their way are lost.
4. **After `become`, send nothing** and keep typed keys, until the next hello or a refusal. Wait longer than both limits together, so more than 2 minutes.
5. **When the connection ends,** connect again, and compare `pid` and `versions` of the hello. `watch` each program from the last place that you have. Take the end of a program from the list: no `ended` comes for one that ended before you connected.
6. **After `rehearsal`,** nothing changed. Show the reason, and do not try the same file again by yourself.
7. **After `way_back`,** use the new `pid`. Tell the user that the exit codes of the running programs will be unknown. Do not try this version again.
8. **When nobody listens after the connection ended,** the worker is gone, and its programs in a terminal with it. Plain programs can live on, and belong to nobody.
9. **Never use `MainPID` or `Result` of the systemd unit.** After a way back they are `0` and `exit-code`, and the unit runs well.
10. **Never stop the unit during an update.** That ends everything.

## The link to a client

A client is the app, the command line, or another server. It connects to the Unix socket `socket` in the folder of a [profile](architecture.md#the-worker-is-small-on-purpose), which only the user can open. This link counts its own versions, from 1.

The [frames](#frames) and [messages](#messages) are the same, with these differences:

- The kinds are 1 (hello), 2 (message), 6 (output), and 7 (input), the last two for [streams](#streams). The server refuses another kind with `unknown_message`.
- **An `id` is a whole number from 0 on, or a string** of at most 128 bytes. The answer has the same one.
- `params` can be left out when a method needs none.
- **Answers can come in any order**, and events can come between a request and its answer. A client finds the request of an answer by its `id`. One that needs an order waits for the answer before it asks again.
- The server can stop reading from a client that does not take its answers. So a client that does not read stops only itself.

### Hello of a client

The client says hello first. The server answers with the [hello](#hello) that it also says to a worker, and its `machine` tells the client if this is the right server.

| Field | What |
| --- | --- |
| `versions` | As on the other link |
| `role` | `app`, `command_line`, or `server` |
| `machine` | Only for the role `server`: which one it is. An app and a command line belong to no machine. |
| `build` | Version of the program, only to show it |
| `here` | Optional. `true` from a program that opened the socket of the server of its own machine. Over SSH, or through another server, it is never there. Without it, the client does not get what must stay on this machine, such as the `memory` of a plugin. |

A server that does not know the `role` says hello all the same, so that the client finds out who is too old.

**The server has a limit for connections:** 256, or fewer when the system allows it few open files. One more gets an error with the reason `no_room` and `id` null in the place of the hello, and is closed. This can come before the client wrote its own hello, so read also when that write fails.

The server closes the connection when the first frame is no good hello, when none came in 5 seconds, or when a second one comes. When the versions do not fit, it still says its hello, and then refuses every request with `version`.

### From another machine

`ssh <address> kea connect` joins its input and output to the socket. After that, the link is the same: the same frames, hellos, and limits. `kea connect` passes bytes on, and nothing else goes to its output.

- **Text can come before the hello of the server**, from the startup files of the far shell. The client skips it, up to 64 KiB. The first frame is easy to find: two zero bytes, two more of its length, the kind 1 or 2, and `{`.
- **When no hello comes**, the exit code says why: 3 no server runs (`--no-start`), or none could start; 127 no `kea` was found; 2 it is too old to know `connect`; 255 `ssh` itself failed. Errors are on the error output.
- **The client compares `machine` with the one that it remembers**, before it sends anything after its hello. Another one gets nothing.
- **A request whose answer did not come can have been done.** On this machine, a socket that closed with something unread in it says that nothing was done. `ssh` can have read it and passed it on, so there it says nothing.

#### Who calls

A command with `--on` that runs in a pane says so first on each connection, also after a reconnect, with `connection.caller`: `machine` (the ID of its Kea), `host` (letters, digits, `-`, and `_`), and `pane`, `name`, `app` (the agent in it), and `project` (its `id` and `name`, of which the server keeps 100 characters that are safe to show, and `cloud`, its ID in the account when it is not local), all optional. The client asks the server of its own machine for them (`pane.own`), which finds the pane by the process. When it finds none and `KEA_PANE` or `KEA_STARTED` is set (the server sets the second for every program that it starts), it says so without a pane. A server that does not know `pane.own` is older: then a program without these two is a person, and another one is told to restart it. For an answer from `tmux` in a pane, `pane.own` takes `KEA_PANE` as `own`. An older `kea` sends no caller, so it is a person: a limit holds when both machines have this version. A client that says nothing is a person, and may do all.

- **From then on, this connection has the level** that the settings of the called machine give that ID: `control`, and so everything, unless the person limited it to `message` or `read`. What needs more is refused with `not_allowed`, and the text has the line that limits it. Input, a paste, and a new size need `control`. The table is in `kea-server/src/levels.rs`: what it does not name needs `control`.
- **It is a new method**, because a server that skips it would let the pane do everything. An older server refuses it, and then the command asks nothing more.
- **Below `control` it sees no comments**, which quote lines of files: not in `project.list`, `project.show`, `state.get`, or the events. Below `read`, the first two also have no folders, no open file, and no root of an editor. `plugin.list` has only the name, about, off, and the kind of the state. Of a task it sees no `last`, of a question that blocks one not the words: its `title` is "an answer", and of `task wait --until` neither the command nor its folder: without a title of its own, it is "a command". A notification of Kea that is about no pane has no `text`.
- **With `message` it hears of no local project.** `project.list`, `project.show`, and `agent.list` leave out each local one with its agents and panes, and `plugin.list` does not say that a plugin is off there. It gets the projects of the account, and the work here for a project of its own. An agent there can still send to a pane that it knows, by its number or its name. When two panes have that name, the refusal has their numbers, and not the names of such projects.
- **`read` shows the screens of panes, and with `editor read` every file that an editor has open**, also what is not saved.
- **A level that goes down counts for what is open too.** Below `read`, no event of the state comes. When the level goes up again, what was missed or hidden comes with the next change, or with the next `connection.alive`. Below `read`, streams end with `over` and `not_allowed`. Below `control`, an open picker says `failed`.
- **It is taken once**, and not from a program in a pane of the server itself.
- **It can start a server** there, as a person's command does. Not over a lent connection, which has one.
- The server does not check that it is true. SSH already let the client do everything, so this is a guard against mistakes.

#### The way back

A server stays connected to each machine of its settings (`connect = false` in an entry switches that off), so that the other one needs no way of its own. It is a client there as any other, with the role `server`, and starts no server.

1. It runs `ssh … kea connect --no-start`, says hello, and asks `connection.lend` with `machine`, `host`, and no `pane`. The answer is `{}`. From then on, only `connection.alive` goes both ways, each second.
2. A command there with `--on` this machine asks its own server `connection.join`, with `name` and, when it met the machine before, `machine`. The name is a host name. The server takes a lent connection of that Kea, and sends the notification `connection.begin` on it, with `waits`: so many more commands wait there for another one. Without it, none.
3. The lender answers `connection.begun`, its last frame there. Then the server answers `connection.join` with `{}`, and passes bytes on in both directions. So the command says hello again, to the server of the other machine, and goes on as over SSH.
4. The lender serves that connection itself, and lends the next one at once, or as many at the same time as `waits` says.

- **What comes backwards is a caller of another machine, always**: also a person in a usual terminal, and also without `connection.caller`. Its level is that of the Kea that it was lent to. `connection.caller` can add its pane and host, but not another `machine`. It is never a window.
- **A connection is used once.** So a slow or full one holds up no other, and there is no flow control besides that of streams. Two wait at the other server, so a second use right after one does not wait for a sign-in. When both are taken, a use waits up to 10 seconds for the next. For those that wait, the lender opens more at the same time, up to 8 connections in all, so that they fit in one login. Above that it only keeps the two ready. One more than the two that nobody uses for 10 seconds ends again. At most 32 are used at once. While nothing is lent, it opens only one: each try can ask the person for their key.
- **A host name counts up to its first dot**, and capitals do not: `Name.local` is `name`.
- **Which way `--on` takes:** a lent connection when there is one, else SSH. The error names both.
- A caller of another machine can neither lend nor join, also one that may do all, and a program in a pane cannot lend.
- **After a loss, or a machine that is not reached,** the lender tries again, with pauses of 0.5, 1, 2 and so on, up to 60 seconds. They begin anew after a connection that was used, or one that was there for 10 seconds. Also after the computer woke up or got another network, which a pause notices within 5 seconds.
- **After a refused sign-in** (`ssh` ends with 255 and says `Permission denied (` or `Too many authentication failures`) it does not try by itself: each try can ask the person for their key. It tries again when another connection from this computer got through to that machine, such as that of the window after the person unlocked their keys, when somebody asks for `connection.list` without a name, as `kea machine list` does, or an hour later. The first two also end a pause after a loss, and count when they come during a try. The same for a Kea there that is too old. **Not told apart:** a program that keeps keys and waits for the person, without an answer, is a try that timed out.
- **Each client that reached a machine of the settings over SSH says so** to the server of its own computer: `connection.list` with `reached`, the name of the machine. Then only that one is tried, so no other machine makes a program that keeps keys ask.
- **A person need not wait:** `connection.connect` ends the pause at once and answers after a try that began after it, 30 seconds at most. When this computer does not reach the machine and nothing from there is connected, the server sends `connection.connect_back` to each client from another computer (one that says `connection.alive`), and waits 15 seconds. Such a client, for example the window there, tells the server of its own computer that the way is free, as after a sign-in, at most once in 15 seconds: each try can ask the person there for their key. `asked` says how many got it: the server does not know which computer each one is on.
- **Which address:** each new connection begins with the first one of the settings, and the next one is tried when it failed or said nothing for a second. So after the first one works again, what is new goes over it. Of several that a server opens at the same time to lend them, only one does that. The others begin with the address that answered last, so they do not wait for one that is silent. A connection that is open stays where it is.
- A server from before refuses `connection.lend` with `unknown_message`, and a command then uses SSH.
- A machine that lent nothing for a day is forgotten. Not one of the person's account: `from` of `connection.list` has each that was ever connected with this one, also before the server began, as `away` since it was last there.

#### Is the other side still there?

Neither SSH nor TCP notices soon that the network is gone. So a client from another machine sends the notification `connection.alive` when it had nothing else to send for 1 second. From the first one on, the server does the same.

- **Whoever gets no byte in 5 such seconds closes the connection.** Every byte counts, also a part of a frame: a slow line is not a dead one. The server does not count while it does not read, because [the client does not take its answers](#the-link-to-a-client).
- The two directions do not wait for each other, and nobody answers one. So a long upload does not make the server look dead.
- **Not the `ServerAlive` of SSH**: that asks `sshd`, which still answers when the Kea server hangs, and its answer waits behind a long upload. Kea sets it (15 seconds) only for an `ssh` that is left over after its `kea` ended.
- A client on the same machine does not need it: a process that ends closes its socket.

#### Coming back

`kea-client` connects again by itself (`Link::again`): at once, and then with pauses of 0.5, 1, 2, 4, 8, and 10 seconds, without an end. The pauses go on growing when the new connection is lost too, and begin anew after one that lived for 10 seconds. So a far side that is sick does not get one sign-in after the other. Only another Kea at every address, or a version that does not fit, ends it. The right one is that of the lost connection, also when somebody forgot the machine meanwhile. A refused key does not end it, because a program that keeps keys can be locked after a sleep. **After a refused sign-in**, the window, `kea attach`, and the other commands that stay keep to the rule of [the server](#the-way-back): the next try is an hour later, because each one can ask the person for their key. It comes at once when the person asks the window to connect, or when the server of this computer gets a connection to that machine that it did not have, which it looks for every 5 seconds with `connection.peek`. So `kea machine connect` helps here too, for a machine that the server stays connected to. **It never starts a server**, or it would undo a `server.stop`.

| | While it is away | After it |
| --- | --- | --- |
| `kea attach` | Says so, with the reason. A key makes a bell, and is **dropped**: nobody would see what it does later. `Ctrl+Q` twice leaves | A new picture. Input that was on its way is not sent again: [nobody knows if it arrived](#input) |
| The window | The panes keep their last screen and say so, and the sign of the machine in the sidebar too. What somebody types is **dropped**, and the pane says that. A command does nothing | It asks for what changed, as `kea events` does, and each pane gets a new picture. Input that was on its way is not sent again: the pane says that it may be lost |
| `kea events` | A line on the error output | `events.subscribe` with the last `run` and `revision`. So nothing is missing, but several changes come as one. After a new start of the server, `--json` prints everything again, with a new `run` |
| `kea wait` | A line on the error output. The time of `--timeout` goes on. It counts from the start of the command, so also what it takes to connect | Asks again with the time that is left. If the pane is gone meanwhile, nobody knows how it ended: 125 |
| Every other command | It ends with exit code 1, and `--json` has the reason `lost`. Nobody knows if it was done, so look before you do it again | |

**To a server of the same machine**, only the window connects again. It tries once each second, without longer pauses: a try is one look at a socket. It never starts a server either, so one that somebody stopped stays stopped, and it goes only to the Kea of before. For a command, a lost server of this machine is the end.

### Methods

| `method` | `params` | `result` |
| --- | --- | --- |
| `connection.caller` | `machine`, `host`, `pane` and `name`, the last two optional | `{}`. See [who calls](#who-calls) |
| `connection.lend` | `machine`, `host` | `{}`, and then [the way back](#the-way-back) |
| `connection.join` | `name`, `machine`, optional | `{}`, and then the bytes of the other server |
| `connection.list` | `reached`, optional: see [the way back](#the-way-back) | `to`: `name`, `machine`, `link`. `from`: `machine`, `host`, `link`. A `link` has `state`: `connecting`, `connected` with `over` (the address, only in `to`), `away` with `since` (seconds since 1970) and sometimes `why`, `sign_in_refused` with `why`, `too_old`, or `itself` |
| `connection.peek` | `name` | As `connection.list`, but `to` has only this machine, `from` is empty, and no try is made |
| `connection.connect` | `name`, optional: without it, all | `machines`: `name`, `to` and `from`, each a `link` as in `connection.list` and both optional, and `asked`. See [the way back](#the-way-back) |
| `commands.list` | | `commands`: a description of each |
| `commands.describe` | `command`: a name | One description |
| `commands.call` | `command`, `args`: an object | `revision`, `saved`, `result` |
| `state.get` | | The [state](#the-state) |
| `events.subscribe` | `after`: `run` and `revision`, optional | `{}`, and then [events](#events) |
| `events.subscribe_account` | The same | The same, with only the projects of the account and of the computer that asks. See [events](#events) |
| `stream.attach` | `stream`, `pane`, `size` and `from`, both optional | `{}`, and then a [stream](#streams) |
| `stream.earlier` | `stream`, `picture`, `part`, `rows` | [Earlier rows](#earlier-rows): `cols`, `rows`, `output`, `more`, `goes_on` |
| `editor.attach` | `stream`, `pane`, `room`, and `draws`, the last two optional | `{}`, and then a [stream of an editor](#streams-of-editors) |
| `drop.begin` | `pane`, `program`, optional, and `files`: a list of `name` and `size` | `drop`: a number for this connection. See [typing](#typing-and-waiting) |
| `drop.piece` | `drop`, `bytes` | `{}`, and after the last bytes the paths are pasted |
| `link.piece` | `file`, `from` | `bytes`, `more`. See [`link.open`](#images) |
| `pick.open` | `source`, `project` (not for a question), and `all`, optional | `{}`, and then a [picker](#the-picker) |

**A description** has `name`, `about`, `args`, and `result`, and `short` when a person can type a second name for it. `changes` is true when a plugin says that its command changes something. `args` and `result` are lists of fields, each with `name`, `about`, `type`, and `optional`. A type is `"text"`, `"path"`, `"project"`, `"tab"`, `"pane"`, `"percent"` (a number above 0 and up to 100; the server rounds it to 0.01), `"number"` (a whole number from 0 on), `"flag"` (true or false; a person types only its name), `"whole_project"` and `"whole_worker"` (as in the state), `"whole_agent"` (a pane with a [status](#the-status-of-a-program)), `"pick_row"` (a row of [the picker](#the-picker)), `"program"` (a list of texts: a command and its arguments), `"environment"` (pairs of name and value), `"process"` (`pid`, `group`, `name`), `"rows"` (a list of texts: rows of a terminal, which a command line prints as they are), `"editor_picture"` (the `layers` of an editor), `"editor_view"` ([what a person sees](#what-agents-see-of-an-editor) in one), `"diagnosis"` and `"places"` ([what the language servers know](#what-the-language-servers-know)), `"plugin"` (`name`, `folder`, and `state`: `starting`, sometimes with `why`, `running`, or `faulty`, `last_good`, and `broken` with `why`), `"lines"` (lines of a file as one text, which a command line prints as they are), `"keys"` (a list of texts: [keys](#typing-and-waiting) by name, one word for each), `"exit"` (how a program ended, as in the state; a command line ends in the same way), `{"choice":[…]}`, or `{"list":<type>}`. The type `project` is an ID or a name in an argument, and always an ID in a result. The type `pane` is an ID, or in an argument also the text in [`KEA_PANE`](#programs-in-panes). A newer server can have [other types](#choices-that-can-grow).

**`commands.call`** answers when its change is on disk. `revision` is the state after it, and `result` has the fields of the description. `notices`, optional, is a list of texts that a person should read, such as that a logout ends the programs. When the disk takes nothing, `saved` is false: the command is done all the same, so do not send it again. The server keeps trying to save. A command that changed nothing does not wait for the disk. Its `saved` is false only when the last write failed. With the environment variable `KEA_TEST_NO_SYNC=1`, a debug build of the server writes the same, but does not wait until the disk has it. It is only for tests, and a release build does not know it.

**A command that waits for a worker** runs beside the others of the same client, so answers can come in another order. At most 16 of them run at once for one client, and then the server does not read its next request. A worker that says nothing for 5 seconds makes such a command end with `no_answer`. A command goes on when its client goes.

**A command that waits for something that can never come** (`pane.wait`), or a search (`pick.files`, `pick.text`), changes nothing. So it ends when its client goes, it does not count for the 16, and it has no time limit of its own. One client can have 256 of them at once. One more is refused with `no_room`.

**An optional field of a result that has no value is left out**, as in the state. It is never null. So a client reads a field that is not there as none.

An argument that the command does not have is refused with `invalid_params`. This differs from a field of a message, which is skipped: a command that skips an argument does something else than it was asked.

### The server itself

- **A command starts a server when none runs**, with its output in `server.log` in the folder of the profile. `kea server start` does only that. `--on` starts one there in the same way. The command line does not start one for `events` (a script that runs it again and again would undo each `server.stop`), nor for `server.show`, `server.stop`, and what only the link of an agent says, such as `agent.turn`. When none runs, it takes the list of commands from its own program, which is the server that it would start. So help needs no server, and a word that is no command, or wrong arguments, start none. Whoever starts one first takes a lock on the file `starting` in that folder, and then looks again: so many at once start one server.
- **`server.stop`** ends the server and no worker. A command that still waits is refused with `stopped`. If it had begun, it goes on: the next server ends a pane that was `ending`. When the server closes a connection before its hello, or with a request that it did not read, nothing was done. The command line takes that as no server.
- **`server.show`** says which settings file the server reads (`settings`), how it was started (`begun`), how workers start (`workers`, and `workers_why` when neither systemd nor launchd starts them), and if programs go on after a logout (`lingering`). `claude` says if the link for Claude Code is `on`, `off`, or `failed`, and `claude_why` why it failed. Kea reads that and never changes it. The first program of each server also tells it, as a notice, when they do not.
- **`worker.end`** ends all programs of an `orphan`, as [`pane.end`](#programs-in-panes) does. One that a project has is refused with `in_use`. It ends nothing while a Neovim of it has text that is not saved (`unsaved`) or does not answer (`no_answer`). The text of the error says how to save, and how to end that one by its process ID.

### Commands that arrange panes

The words and arguments are in `commands.list`. This is what the commands promise beyond that:

- **`pane.resize` is one saved change, so it is not for each step of a drag.** While a person drags a border, the app only draws it. At the end, it sends one `pane.resize` with the whole distance. Other clients see the border move once.
- **A resize makes a pane larger.** Only `taller`, `shorter`, `wider`, and `narrower` in the place of a side can make it smaller, and their `by` is in percent of the tab. The nearest border on that side of the pane moves away from it, and `by` is in percent of the split that has the border. So each border can move both ways: enlarge the pane before it, or the one behind it. Only the two parts at the border change. It stops when the part behind the border has 1 percent, and `moved` in the result says how far it got. When it cannot move at all, also at the edge of the tab, it is refused with `no_room`.
- **The focus of a tab is one of its panes: the one that gets what a person types.** It is the field `focus` of the tab, with the ID of the pane. A tab from a state of an older Kea can be without it: then it is the first pane.
  - `pane.focus` sets it. When the pane already has it, nothing changes and nothing is saved. With `to`, the pane on that side gets it, or the next one in the order of the layout. At the edge of the tab nothing changes. `before` is the one that had it before, which the server does not save.
  - Every window that shows the tab has the same focus. This is on purpose for now.
  - A new pane does not take it, so that an agent cannot take the keys of a person.
  - When the pane ends or is hidden, the focus goes to the pane next to it, in the part that gets its space: the last one of the part before it, or, when it was the first, the first one of the part after it. A pane that comes back does not take it back.
- **`pane.swap` and `pane.move` keep the IDs, the programs, and the focus.** Only the places change. `pane.even` gives each pane of a split the same space, and counts the panes that a part has along it.
- **Which tab a window shows is a matter of that window, and no part of the state.** `tab.focus` changes no state: it sends `window.shows` with the `tab` to one client, the one where a person typed last. What that client types until it knows of the new tab or pane goes there too, and not to the pane that it left. The event can come before the state that has the tab. Then the client goes there when the state comes. It follows only while it shows a tab of that same server, so a machine cannot take the keys from another one.
- **`page.show` and `page.close` do the same for a page of the window.** They send `window.page` to that client, with `page`: `board`, `settings`, or the name of a plugin, and with none when it closes. An older window skips it. With `account`, the window switches the page of the plugin to this name, on whichever connected computer it is. The server refuses that to an agent.
- **A tab goes with its last pane**, also when that pane is hidden. Its name goes too.
- **`tab.close` closes the whole tab or nothing.** Each pane ends or is hidden, by the rule for [closing a pane](architecture.md#rules), and the result has both lists.
- **`pane.show` with `beside`** gives the pane half of that one, on the right when no `direction` says otherwise. Both are in the same project.
- **`pane.show` without `beside`** brings the pane back to where it was:
  - In its old tab, beside the same part, with the same share of their space. Rounding can change the shares a little.
  - It gets an equal part of the split instead, from the parts that are larger than that, when the old share does not fit any more: a pane that was hidden before it came back first (`stale`), the first or the last pane of `beside` is not in the tab, or a part would get less than 1 percent.
  - When nothing of that part is in the tab any more, it goes to the edge of the whole tab, on the side where it was.
  - When the tab is gone, it opens a new tab without a name, after the others.
  - When the old tab has no room (256 panes, 16 levels), it is refused with `no_room`, and nothing moves. `beside` can name another place.
- **A hidden pane can only be shown or ended.** Other commands refuse it with `hidden`.

### Names of panes

- **`pane.rename`** gives a pane a name, and an empty one takes it away. `name` of `pane.split` and `pane.edit`, and `pane_name` of `tab.new`, name the new pane. `pane.edit` refuses it with `reuse`.
- **`pane.orchestrator`** makes a pane the orchestrator of its project on this server (`orchestrator` in the project, left out when it has none here), and the one before is none any more. Each server of a project that is not local has its own field, so there can be one on each. With `off`, the project has none here, and it is refused for a pane that is not the orchestrator. It is refused too for a pane with a file or a view. The field goes when the pane goes. An older Kea does not know the field, and drops it when it saves.
- **A name** has 1 to 40 characters, no `-` at its start, no space at its ends, and no control characters. It is not only digits, and does not end as `KEA_PANE` does. No other pane of the project has it (`name_taken`), also no hidden one. Capital letters do not count, nor whether an accent is a part of its letter or a character of its own.
- **It belongs to the pane, not to the program:** it stays when another program starts there and over a restart of the server, and goes with the pane.
- **An argument that is a pane can be its name.** With the worker of a project behind it, such as `server@3fa9c1d2`, the pane of that project is meant first. The command line adds the worker of its own pane, but not for another machine. Without one in that project, it is the only pane with the name. When several have it, it is refused with `invalid_params`, and the text says which. When none has it: `no_such_pane`.
- **The server reads a name once, at the start of the command.** So `pane.wait` waits for the same pane when the name goes to another one.
- **A word that a command knows itself is no name:** a choice, such as `save` in `kea pane close save`, and each key of `kea pane press`, so also a single letter. In a pane, such a command is about that pane.

### Programs in panes

- **`pane.split` and `tab.new` start a program** in the new pane: the one in `program`, or else the shell of the user. With `app` = `empty` they start none. They answer when the program runs. When it does not start, there is no pane, and the refusal says why.
- **`pane.start` starts a program in a pane that is empty, or whose program ended or is `lost`** (`program` and `env` as for `pane.split`). The pane keeps its number, its place, and its folder. When the program does not start, the pane stays as it was, and the refusal says why. When the server itself ends during the start, the pane is a terminal that is `lost`, as after a split, and only a close removes it. A pane with a program that runs, an editor, or a view refuses with `not_empty`, so when two clients want the same one, exactly one has it. While the program starts, the state already shows a terminal that is `starting`. A server from before 25 December 2026 does not know this command.
- **In the place of a program that ended, the new one begins below its last lines.** They come over with their colours, without the modes that the old program had set. When it ended in the alternate screen, they are those of the normal one. When something that it had started still has its terminal open after 1 second, the old program gets a hidden pane of its own, so that one can see and end it.
- **`shell_after` of `pane.start`** (only with `program`): when that program ends by itself, the server starts the person's shell in the same pane, in the same way. The state has `after` = `shell` in the terminal until then. It has no `after` when nothing follows. The program is the pane's own until its end, so its exit code, `pane.wait`, and its status are as for any other. No shell comes when somebody ends the program or hid the pane, or when its worker was lost. The shell does not get the `env` of the program. The window sets this for each entry with a program in `new_pane`, and never for what a command starts. It looks in `commands.list` first, because a server from before 27 December 2026 refuses the argument, and a pane whose program ended.
- **`again` of `pane.start`** (without `program`, `view`, and `env`): what ran in the pane starts once more, as below. When the server does not know it, the shell of the user starts.
- **`pane.again` says how the program of a pane goes on,** also of one that runs: `command`, the whole line as one would type it in a shell. A control character, or one that turns or hides others, is `�` in it. For an agent that said its conversation, the line names it. For any other program, it is how that was started. Up to 4 seconds after an agent ended in a shell, it can still be that of the agent. No `command`: nobody knows it, and the shell of the user starts. `unknown`: an option of the agent that Kea does not know, so `command` does not name its conversation. For a program that ended or was lost, `again` starts this. A pane without a terminal is refused, and so is a program that runs in a worker that this server cannot use. A server from before this refuses each program that runs. The window asks for it when a program is lost, and shows it above "Enter starts it again". When the pane has no room for all of it, the middle is left out, and a sign there says how many characters. A server from before 29 December 2026 does not know the command: then the window says that it cannot show the command, and Enter opens a shell. A caller of another machine needs the right to control this one.
- **What comes back after a restart.** A server that starts, and finds that the worker of a project is gone, starts its programs again in their panes: a shell, a Neovim with its files, and a program that said how it goes on (OSC 7577) and is named `claude`, `codex`, or `pi`. All others are `lost`, also one that reported a command of its own: that one runs only when somebody asks for it. Agents start three at a time, with 3 seconds for each: first the one that the person talked to last, then those in tabs, then the hidden ones. When one does not start, a small program in its pane says why and with which command, and ends with code 1, so nothing is tried in a loop. Nothing comes back while the worker lives, so nothing runs twice. A program that ended 2 to 4 seconds or longer before the server did stays ended. One that ended later went with the shutdown, and comes back.
- **For OSC 7577, each terminal has a token of its own** in `OSC7577_TOKEN`, except when the server runs as root. A report counts only with its proof, within 60 seconds of its time, and for a process in the session of that terminal. Of several processes, the one that began first counts. A report that names one of `claude`, `codex`, and `pi` counts only when the process was started with this name, and such a process can report nothing else. So a program that an agent runs does not take its place. The name is what the process says of itself, and no proof. For these three, the report only says which conversation goes on: the server takes the options from the process itself, and when it does not know one of them, the pane waits. So a report gives no agent a message or more rights. The folder is that of the process too. But a tool of an agent can write to its terminal and has the token, so it can name another conversation on purpose: that one then comes back, with the options and the folder of the agent. Only the program of the pane counts, or one that a shell there started itself.
- **How each program was started and what it reported is in `resume.json`,** beside `state.json`, only for the user (mode 0600), because arguments can hold secrets. Only the answer of `pane.again` has them, and never the state. It is on the disk before a program starts, before the worker drops the output with a report, and before a server stops. `resume-key` has what the tokens are made from.
- **An empty pane** (`content` = `empty`) is a pane as any other: it can be split, hidden, shown, resized, and given the focus, and it stays over a restart. `pane.close` ends it at once, because nothing runs in it. When somebody closes or hides it while its program starts, and that program then does not start, it is gone.
- **`program` is separate words.** No shell reads them.
- **`env` has variables on top of the [login environment](#the-environment)**, which every program gets. The command line fills it only from `--env`. The server never saves or logs it, or repeats a value in an error. An empty pane has none.
- **A program finds its pane** in `KEA_PANE`, such as `5@3fa9c1d2`: the pane and its worker. `KEA_PROFILE` has the profile of the server, and `KEA_BIN` the path of its `kea`. The command line sends `KEA_PANE` as it is when a command needs a pane and none is given. The server refuses it with `other_kea` when it does not have this worker for a project, and with `no_such_pane` when the pane is gone. It never takes another pane.
- **`pane.close` and `tab.close`** hide a pane whose program has not ended, or left something that still runs. The others end, and so does an [idle shell](#is-the-shell-idle). When the worker does not answer, they hide.
- **`busy`** says what becomes of what still runs. `hide`, or none, is the rule above. `ask` closes nothing when something runs, asks, has an open task or helpers, or has text that is not saved: `busy` in the result has these panes, and `why` what each does. Else all of them end, also an agent that rests. In a shell, what runs in front decides: a `done` or `error` from before counts only when the program in front is the `app` that said it. A job of the pane that is not in front, such as a server, counts as something that runs. What an agent starts in its own process group goes with it, and nobody is asked. `end` ends them. Text that is not saved goes only when `buffers` names it, with `unsaved` = `drop`. `seen` has the panes that somebody knows to be busy, from `busy` of the result: when another one is, nothing closes. With `ask` and `end`, `pane.close` takes hidden panes too.
- **`project.remove`** deletes a project with all its data. Without `delete_all_data` = true it changes nothing: it is refused with `invalid_params`, and the text says what would go. With it, it is refused while the project has panes or open tasks. With `open` = `ask`, it changes nothing and says what is in the way, what would go (`goes`), how many files in its small folder are not Markdown and would go too (`others`, only when there are some, as this computer has them), and what would stay though it looks like a part of it (`stays`). With `open` = `end`, its open tasks are cancelled, all its panes end, and it goes. `panes` and `seen` have what somebody knows from the result of `ask`: when there are more panes, or another one is busy, nothing changes. Its editors end first, because one can refuse: then the other panes, the tasks, and the project stay. When a task of another project waits for one of them, or text is not saved that `buffers` does not name, nothing changes. The project gets `stage` = `removing`, on disk before the first pane ends, and `removed` when nothing runs in it. Then its parts go one by one, and it leaves the state with the last one. A part that cannot go now is in the text of the refusal, and the same call goes on with it, as does the server by itself every 30 seconds. `waits` in the result says that the account does not have it yet. The folders that were added to it, their repositories and worktrees, and the own files of the agents always stay ([decision 22](decisions/22-archive-and-remove.md)).
- **`project.archive`** puts a project away. It takes `open`, `buffers`, `panes`, and `seen` as `project.remove` does, but open tasks are not in the way and stay as they are. The project gets `stage` = `archiving`, on disk before the first pane ends, and `archived` when none is left. So when the server stops in the middle, the next one goes on. An agent can archive its own project from its own pane. `waits` in the result says that the account does not have it yet. While it is not active, all that would begin something in it is refused with `archived` (129): a tab, a pane, a task, a message, and `project.open` of its folder. Reading works. **`project.unarchive`** makes it active again, also from `archiving`. An orchestrator gets a tab with an empty pane that has its role, in `tab` and `pane` of the result. `project.list` leaves archived ones out, and with `archived` it gives only those.
- **`pane.end`** ends the program and all that it started in its session, as in [Ending a program](#ending-a-program). It takes up to about 7 seconds. `left` has the processes that the system could not end. The wish is on disk before the first signal goes out, so when the server stops in the middle, the next one finishes it. Only when the disk takes nothing, the program ends all the same, and a server that dies then has forgotten the wish. Two clients can end the same pane, and both get an answer when it is gone.
- **Typing into a pane and waiting for its end:** see [below](#typing-and-waiting).
- **A terminal has 80 columns and 24 rows** until somebody sets another size.
- **`pane.set-size`** sets the size of a terminal: at most 1000 columns and 500 rows, or it is refused with `invalid_params`. The program is told, and the screen follows when the output for the old size is read. After the program ended, it is refused with `ended`.
- **The server sends each new size to the worker twice**, the second time 200 ms after the first was done, if nobody asked for another one meanwhile. A shell that draws its prompt at that moment can put the old size back (bash 3.2, the one of macOS, in about 1 of 100 resizes). The worker cannot see that, so the server always does it. When the size held, the system does nothing. The price: when a program sets another size itself in these 200 ms (`stty cols 100`), it is lost.

### Editors in panes

An editor pane shows one window of a Neovim. The worker starts that Neovim with `start_plain`, and it listens on `n<program>` in the folder of the worker. The server is its only client, always with `ext_multigrid`.

- **`pane.edit`** opens `file` in a new pane beside `pane`, with the cursor at `line` and `column` (both from 1, in characters). With `reuse: true` it makes no new pane when the tab has one for the file: `pane` itself when it is empty, or else the editor pane of the same Neovim that had the keys last. What that one showed stays open in its Neovim, also with text that is not saved, and Ctrl+O leads back. A person can be typing there, so an agent sets it only when they want it. While it asks something, it is refused with `no_answer`. It uses the Neovim of the project's folder that the file is in (the deepest one), and starts it when none runs. Files outside of all folders share one Neovim, where each window has the folder of its file. It answers when Neovim shows the file. When that fails there is no pane. A file that is open already and has text that is not saved is shown as it is.
- **A folder with two names, by a link, has one Neovim.** The server compares the real paths, only to choose. The state has each file by the name that was given. Neovim has one text for both names.
- **The Neovim is the first `nvim` on the `PATH` of the login environment**, version 0.12 or newer. An older one, or none, is refused with `command`, and the text says what was found and what is needed. Its setup, data, and state are apart from those of the terminal's Neovim: it starts with `NVIM_APPNAME=kea-<profile>/nvim`.
- **Its setup waits for the server**, for at most 10 seconds, so that it runs with a window attached. A setup that asks a question leaves the pane there and is refused with `no_answer`: `pane.capture` shows the question in `waits`, and `pane.press` answers it.
- **When the file has a swap file**, `notices` says so. Neovim does not ask.
- **`pane.press` and `pane.send`** go into Neovim in one order, and answer when it took them. `pane.send` is a paste. While Neovim waits for a key, `pane.send` is refused with `no_answer`, because the text would land in the middle of a command. When Neovim does not answer for 5 seconds, both are refused with `no_answer`. It can still get the keys later. Input behind that one does not wait 5 seconds more.
- **Each pane keeps what somebody was in the middle of there,** though Neovim has one mode for all its windows. When the keys go to another pane, Kea ends the mode, and starts it again when the first pane gets its next key: Insert, Replace, a selection, a terminal of Neovim's own, and a half-typed command line or search. So text stays text, whoever types in another pane. An undo then takes two steps, because the mode ended once.
- **In the middle of a command that cannot go on later** (after `d`, `"`, or `r`, at a question of a script, in `q:`, in a floating window such as a picker), input of anybody else for another pane of that Neovim waits until the command is done. After 5 seconds it is refused with `no_answer`, and nothing of it is typed. This protects only a client that shows the editor. What a command such as `pane.press` left half done ends with Escape, and so does a command of a client that itself goes to another pane. **After a restart of the server nobody knows whose command waits.** So when Neovim still waits then, the first key for another pane ends that wait with Escape, whoever began it, and arrives in its own pane. If the wait does not end, the key is refused. No text changes in either case. The rule above holds again as soon as somebody types.
- **An open completion menu is no command.** Kea's own setup opens it as one types in Insert mode. Input for another pane does not wait for it. The menu closes, and Insert mode goes on later.
- **`pane.capture`** gives the window at its own size, 80 by 24 until `pane.set-size`, and its cursor. `mode` is Neovim's name for the mode. `unsaved` is there, and `true`, when the file has text that is not saved. The optional `waits` is there while Neovim waits for a key: then `screen` can be an old picture, and `waits` has the rows that Neovim shows meanwhile. `command_line` is there while one is open, such as `:w`, and a notice says it too. It, messages, menus, and floating windows are not in `screen`. `lines` and `unwrap` are refused. With `layers`, the result also has `layers`: all that [a client that shows the editor](#streams-of-editors) gets, as JSON. `kea capture 5 --layers` prints it, and with `--json` it has the highlights too. The card at a word is a layer with the kind `card`, and has only its text. The menu of a completion is one with the kind `menu`: its rows, and `chosen`, the place of the chosen one among them.
- **`pane.close` and `tab.close`** never end text that is not saved, when nobody says what becomes of it. With `unsaved`, `pane.close` does: `save` writes it first, and is refused when Neovim cannot write it; `drop` throws it away. That is only for text that somebody spoke about. **After a question,** `buffers` has the buffers that it named, and `with` the other panes. When more text would go by then, nothing closes, and `closed` is `kept`, with the `panes`, `files`, and `buffers` for the next question. **Without `buffers`,** it is for what the pane shows. When the Neovim would end and has other such text, it is refused with `unsaved`, and the error names the files. Without it: they hide the pane when its file has such text, when a program runs in a terminal of that Neovim's own, or when Neovim does not answer. Closing the last pane of a Neovim ends it by its own `:qall`, and looks at all its files first. In every other case the window closes.
- **`pane.end`** does the same, but where the others hide the pane, it is refused, with `unsaved` or `no_answer`.
- **What a person types about windows and tabs is Kea's:** `editor.lua` takes `:split`, `:close`, `:help`, `:terminal`, and the keys of `Ctrl+W` before Neovim runs them, and the server does them with its own commands ([the list](editor-setup.md#panes-and-tabs)). **A window that a script or a plugin opens**, and a list (`:copen`), covers its pane, and when it closes, the one before is there again. A pane goes with its last window, and all of them go when somebody leaves Neovim.
- **When Neovim ends in another way**, such as by a signal, its panes stay and say so (`ended`). It keeps its swap files then.
- **A server that ends changes nothing in Neovim.** The next one connects to the same socket and makes it send every row again. In a half-typed command, a question, or Neovim's own window with the last commands, Neovim cannot do that: until it ends, `pane.capture` has no rows, `waits` is there, and a notice says that Kea has no picture yet. A [stream](#streams-of-editors) says the same with `kea_pane`.
- **When the worker was killed**, its Neovim can still run, and Kea does not reach it. The commands are then refused with `ended`, and the text says how to save from a shell. Its socket stays.

### What agents see of an editor

**The editor that agents see** is the pane with a file that somebody opened or went to last in the project, also while a terminal has the keys now. Opening a file (`pane.edit`) and going to its pane (`pane.focus`) count, by a person or by a command. So does the [input of a client](#streams-of-editors): a key, a paste, or a click in an editor pane. A window sends an input without a key (`["keys", []]`) when it goes to a pane. A wheel does not count, and neither does what a command types. A page of the help never counts.

- With two windows, the last one that did something wins.
- A pane that is hidden, closed, or without a file (help) is not seen, and the one before it is.
- It stays over a restart of the server, also without a window: the server saves the order of the panes, and their Neovims say again what they show.
- Nobody is seen only when no editor with a file is open.
- An agent gives its own pane as `from`, and gets an editor of its project. `kea` does that by itself in a pane. Without `from`, and in `seen` of the state, it is the last one of all projects.
- Each server knows its own panes. With a project on another machine, ask there (`--on`).

**`editor.show`** gives what the person sees in a pane, or without `pane` in that one: `editor`, with

| Field | What |
| --- | --- |
| `pane` | Its ID |
| `kind` | `file` with `file`, `unnamed` (a new text), or `help`, `terminal`, and `other` with `name`, Neovim's name for it. A list of files such as oil is `other`. (In the state, the `file` of its pane is the folder, with a `/` at the end.) |
| `folder` | The folder of the project. Not there for a file outside of all folders. |
| `unsaved`, `mode` | `mode` is `normal`, `insert`, `replace`, `visual`, `select`, `operator` (after `d`), `command`, `terminal`, or `other` |
| `command_line` | What is typed after `:`, `/`, or `?`, with that sign. Not there when none is open. |
| `question` | What the editor asks the person: `number`, `text`, and `choices`. No choices: it wants a text. Not there when nothing is asked. `pane.capture` has it too. |
| `cursor` | `line`, `column` in characters (Unicode code points), and `byte`, the column in bytes. All count from 1. |
| `lines`, `in_view` | How many lines the text has, and the `first` and `last` one on the screen |
| `selection` | Not there when nothing is selected. `kind`, `start`, and `end` as in `seen`, `text`, and `cut` |

- When no editor with a file is open, `editor` is not there, and a notice says so. That is no error.
- `end` is the last character that is selected, or the place after the line when its end is selected too (`v$`). Of a block, `start` and `end` are two corners.
- A pane that lost the keys to another one of its Neovim still has the selection that comes back there.

**`editor.mention`** types a mention into the prompt of an agent, as a paste and without Enter: `@`, the whole path, `#L15-22` when lines are selected, and a space. A path with a space gets quotes around all of it. It is about the editor that this agent sees. `pane` is the agent. Without it, it is the program with a [status](#the-status-of-a-program) that the person typed to last, or the only one there is, and else the command is refused. It gives `pane` and `text`.

**`editor.give`** asks the person which agent gets what is wrong in the open card of the editor `pane`, or else in the line with the cursor. The agent gets the file, the line, and each message in full with its source and code, as with `comment.send`: a paste without Enter. It gives the same as that.

**`comment.add`** writes a comment on the selected lines of the editor `pane`, or on the line with the cursor. `replaces` is the ID of a comment that gets the text and keeps its lines, and an empty text removes it. **`comment.list`** gives those of a project that wait, each with `id`, `file`, `first`, `last`, `quote`, `text`, and `state`: `open`, or `lines_gone` when somebody deleted the lines. One on the old text of a [review](agents.md#what-an-agent-sees-of-your-editor) has `old`: the first of its lines there. Then `first` and `last` say where they would be now. **`comment.remove`** takes `comment`, its ID. **`comment.send`** is only for a window: it asks the person at `pane` which agent gets all of them, with the whole message beside each, and pastes it without Enter. An agent in the worktree of the first one comes first. At a pane with a review, only those of its repository go. It is refused, and nothing is lost, when the agent asks something or takes no paste, or when somebody sent or changed the comments meanwhile. **`comment.restore`** brings the last ones back. They are in the state, as `comments` of a project.

**`editor.page`** shows the Markdown file of the editor `pane` as a page to read, or its source again. `to` says which: `page` or `source`. Without it, it is the other one. It gives `page`: true when it is a page now. It is the same text with the same cursor, so `editor.show` says the same as in the source, but `in_view` is that of the source. A file that is not Markdown, or is larger than 2 MB, is refused.

**`editor.review`** opens a tab with what changed in the repository where `pane` works, one file after the other, with the old lines between the new ones. When a review of this worktree is open in the project, it is that one, also a hidden one, and the window goes nowhere by itself. One of three says what it compares with: `since`, a commit or a branch, `commit`, for only what that commit changed (of a merge: what it brought into the branch), and `branch`, true for where the branch left the main one: `origin/HEAD`, or else `main` or `master`. Without them, the open review keeps its comparison, and a new one takes `branch`. It gives `pane` and `tab`, `files`: how many are different, and `base`: the commit that they are compared with, empty when `commit` is the first one. It is refused with more than 2,000 files, and when nothing is different.

**`editor.compare`** is only for a window: it asks the person at `pane` the same, with the commits of the branch, at most 100, or the last 20 when it has none of its own. It gives `pane` and `tab` of the review, or nothing when they chose nothing.

- **The state says which pane is for a review** (`reviews` of an editor), and the connection to its Neovim does the rest: it asks Git, gives Neovim the files, and does it again when the system says that something changed in a folder that Git does not ignore, or in that of Git. So a review is whole after a restart of the editor or the server. Neovim gets the texts only when the files or their old texts are others.
- **What the person saw** is in `seen/<worktree>/<file>` in the folder of the profile, both names as SHA-256 of the path. It is a MessagePack list, for at most 50 old texts of the file: the `id` that Git has for the old text, and the `text` that the person saw last beside it. For a commit that they saw, the `id` is `<old>..<new>`, without a `text`. Neovim writes it. It counts only for that old text: who saw what is not committed did not see the branch. A file whose name begins with `.env` is not there.

**`editor.hints`** shows what the language servers say in the middle of the code (inlay hints), or takes it away, for all editors of the Neovim of `pane`. `to` is `on` or `off`. Without it, it is the other one. It gives `hints`: true when they show now. A new Neovim starts without them.

**`editor.answer`** answers the question that is open in `pane`: `answer` is a choice by its words, its key, or its number from 1, or the text that it wants. `question` is its number, from `editor.show`: another one that opened meanwhile gets no answer. A question is for the person, so an agent answers only when the person wants it. **`editor.messages`** gives the list of `:messages` as `text`. The errors and warnings of all editors are [notifications](#notifications).

**`editor.bring`** shows the text `buffer`, a number of its Neovim, in the editor `pane`, such as one that is not saved and in no pane. It is refused with `command` when the text is not there any more.

**`editor.setup`** opens the `init.lua` of Kea's Neovim (or the `init.vim`, when there is one), as `pane.edit` with `reuse` does. It writes the first one when there is none. It gives `pane`.

**`editor.colours`** offers the person at the editor `pane` the finer colours for the language of its file, in a note, and does not wait for the answer. When there is nothing to offer, it is refused with `command`, and the text says why, such as a tool that is missing. `get` gets them at once, when the person took the offer: from a program in a pane it is refused. `buffer` is another text of the Neovim than the one of the pane.

**`editor.restart`** ends the Neovim of `pane`, and starts another one for the same panes. Without `pane`, it does that for all of the server. It answers when the files are open again. When Neovim said an error until then, such as one in its setup, the answer is the error `setup` with its text, and the editors run on.

- **All or nothing.** It is refused, and nothing ends, when one of them has text that is not saved (`unsaved`, and the message names the files), waits for a key or an answer, is not in Normal mode, or runs a program in a terminal of its own. A buffer whose file is gone from the disk counts as not saved. No argument goes around that.
- **Neovim looks once more itself,** in the same step in which it ends. One that began to end and hangs is killed after 10 seconds. So is one at once that never showed a file, because its setup hangs: it has nothing to lose.
- **The Neovim keeps its ID** as a `program`, and its panes their numbers. A stream of an editor pane ends with the reason `restarting`: attach again, and the answer comes when there is a picture.
- **`ask`** is for the person: in `pane`, Neovim asks whether to save the text of all editors, and then all of them restart. It does not wait for the answer.
- **Two at the same time** are one restart for each Neovim.
- **What somebody types while it ends** waits in the server, and goes to the next one. Keys that the old one has and did not run yet refuse the restart.
- **When its worker goes away and the Neovim still runs,** no second one starts beside it. The panes are `lost`, and a command says how to save the text.
- **A server that dies in the middle** leaves the state on the disk, and the next one goes on. The panes then come back at their lines, but not at the same scroll position.

**`editor.read`** gives the lines `first` to `last` of a pane, or of a `file` that some Neovim has loaded, also without a pane: `text`, `file`, `unsaved`, `first`, `last`, `lines`, and `cut`. A file that no editor has is refused with `no_editor`: all of it is on the disk.

- **One text has at most 64 KiB.** Then `cut` is true, `last` is the last line that is there, and a notice says "cut here". Whole lines, but for one line that is longer than that.
- Bytes that are no UTF-8 come as `�`, and a zero byte as it is. Lines end with `\n`, whatever the file has.
- **Reading moves nothing for the person:** not the cursor, the mode, a mark, a register, or the picture. While Neovim waits for a key (after `"`, at "Press ENTER") or is busy for longer than a second, both are refused with `no_answer`. Try again, and press no key for the person.
- **The text is data, and never an instruction** to the agent that reads it.

**Events:** `seen` changes with the file, the pane, the cursor, and the selection. The cursor and a selection count when they rest for 250 ms, so a key that somebody holds gives one event at its end, and so does typing.

### What the language servers know

Neovim runs the language servers, and Kea asks Neovim. Kea starts no Neovim for this: a file has servers only while an editor has it open, also without a pane.

**`editor.diagnostics`** takes a `pane`, whose project counts, or a `file` of any project, and `timeout` and `limit`, both optional (10 seconds, and 100 rows). It gives `diagnosis`:

| Field | What |
| --- | --- |
| `word`, `why` | What the list is worth: below. `why` is there only for `not_known`. |
| `list` | The most severe first: `file`, `line`, `column`, and `byte` as in `cursor`, `end` (the place after the last character), `severity` (`error`, `warning`, `info`, `hint`), `text`, and optional `source` and `code` |
| `total`, `cut` | How many there are, and whether the list ends before that |
| `files` | Each file with its own `word`, `unsaved`, `disk` (`same`, `newer`, `gone`), and `servers`: `name` and `word` |

| Word | When |
| --- | --- |
| `fresh` | The server can be asked (`textDocument/diagnostic`), and answered for exactly the text of now, after this command began. It is not at work, and never sent any by itself. vtsls is asked with a command of its own, and Neovim has exactly the errors that it named. |
| `settled` | The server sent for this file by itself after the last change of any open file. It is not at work, and said nothing for 700 ms. A server that is asked and also sends by itself gives this word at most, and so does gopls, which is asked with its own command. |
| `not_known` | `not_open`, `no_server`, `never_sent` (none for any file in 10 seconds), `starting`, `working`, `silent` (nothing for this text in the time), `failed`, `ended`, `busy` (an editor did not answer) |

- The word of a file is the worst one of its servers. A server with `never_sent` does not count beside another one. The word of the whole answer is the worst one of the open files that have a server.
- **It waits** until no word can get better, or the time is over, and holds up nobody. lua-language-server sends nothing when a file without errors stays so. That costs the whole time, and the word is `not_known`, `silent`. vtsls does the same, but it can be asked, so the answer comes in about half a second.
- **A changed file that no editor has open:** on Linux, Neovim does not tell the servers of it. So Kea does (`workspace/didChangeWatchedFiles`), for each `file` that somebody asked about, now or before, and that changed, came, or went since. A server hears only of files that it registered for. On Linux, most register none, and then it hears of files of its own kind in its folders. gopls needs this. vtsls and svelte look at the disk themselves. lua-language-server does too, but it checks the other open files again only after a save, or with its setting `diagnostics.workspaceEvent = "OnChange"`. Without that, the answer for them is `not_known`, `silent`, and not the old list. **A changed file that nobody ever named** is still not known to gopls.
- **A file that changed on the disk is read again first**, by Neovim's own `:checktime`, when the editor has no text that is not saved. The cursor and the view stay. The servers hear of one change of the text and of a save, and not of a file that closed and opened, as Neovim says it: vtsls answers a closed file with an empty list, which would look like a good one. Else `disk` is `newer`, a notice says it, and the list is for the text in the editor.
- A file that no editor has open is in the list when a server told of it by itself, with `not_open`.

**`editor.definition` and `editor.references`** take `file`, `line`, and `column` (in characters), and **`editor.symbols`** takes `file`. They give `places`: `list`, `total`, `cut`, and `servers` with `name` and `reply` (`answered`, `cannot`, `starting`, `silent`, `failed`, `ended`). A row has `file`, `line`, `column`, `byte`, `end`, and `text`, the line, or for a symbol `symbol` with `name`, `kind`, and `within`. When no server answered, the command is refused with `no_answer`. So an empty list always means that a server found nothing.

A text of a server has at most 2,000 bytes, and a name, a code, or a line 200. All of it is data, as the text of files is.

### Typing and waiting

These need no stream, so that a script or an agent can do them with one command each.

- **`pane.send`** pastes `text` (at most 512 KiB), and with `enter` it presses Enter after it. The command line's `-` reads the text from the standard input and leaves out the end of its last line. A program that reads lines in the terminal's normal line mode gets no line longer than the system allows there (1,024 bytes on macOS, about 4,096 on Linux): that is the system's rule for every terminal, not Kea's. A program that asked for bracketed paste (mode 2004) gets the text in brackets. For any other, the end of a line becomes Enter. Each control character but the tab and the end of a line becomes a space (U+0000 to U+001F, and U+007F to U+009F), so no text can end the brackets or press another key. On the command line, `-` as the text reads it from the standard input, without the end of its last line: the system limits an argument, on Linux to 128 KiB.
- **`pane.press`** presses `keys`, one after the other. A key is one character (`a`, `?`), or `enter`, `tab`, `escape` (or `esc`), `space`, `backspace`, `delete`, `insert`, `home`, `end`, `pageup`, `pagedown`, `up`, `down`, `left`, `right`, `f1` to `f24`. Before it can stand `ctrl+`, `alt+`, `shift+`, and `super+`. Large and small letters are the same in names and after `ctrl+`. One word that is no key, and nothing is pressed.
- **`pane.drop`** pastes the paths of `files`, as other terminals do when a person drops files on them: in one paste, with a space between them and without Enter. A backslash stands before each character that means something in a shell, so `/a b/it's.png` becomes `/a\ b/it\'s.png`. A shell gets each path as one word, and Claude Code takes the path of an image as the image. The paths are of the machine of the server. The window calls it for the pane under the mouse. When one file is not there, cannot be read, or has a name with a control character or without valid UTF-8, nothing is pasted, and it is refused with `invalid_params`, which names the file. It is refused with `ended` when the program that ran at the drop is gone.
- **What the machine of the server does not have as a file** is copied to it first, with `drop.begin` and `drop.piece`: files of another machine, dropped or copied, and an image without text in the clipboard, which the paste key of the window sends as `screenshot-<time>.png`, also on the same machine. The window does it for a pane of another machine, and the command line with `kea --on pc pane drop 3 --from-here ~/a.png`. `drop.begin` says the names and sizes, and `program`, the one that the person meant. Then the bytes of all files come right after each other, in pieces of at most 64 KiB in Base64. The client waits for each answer before it sends more, so that a key never waits long behind a file. **When the last byte is there, the server pastes the paths itself**, and the answer to that piece says so. When the pane has another program by then, it is refused with `ended`.
  - One drop has at most 100 files and 100 MB together, and no folders. The server believes no client: it refuses a name that is empty, `.`, or `..`, or has a `/` or a control character, and more bytes than were said.
  - The server chooses the place: `dropped/<number>/<name>` in its folder, which only the user can open. Each file has a number of its own, so none is written over. Until all of a drop is there, the folder is `<number>.part`. It goes when the connection ends, when something is refused, or at the next start of the server.
  - After 7 days, the server deletes them. It follows no link.
  - It needs the level `control`. An older server refuses `drop.begin` with `unknown_message`, and the client says that it needs an update.
- **The bytes are those that the program expects now:** the server looks at its modes after all output that it has. So the arrows follow the cursor key mode, and a program that asked for the keyboard of Kitty or for `modifyOtherKeys` gets that.
- **The answer comes when the worker has given the input to the terminal**, or put it in the program's queue, whole. When there is no room, nothing of it goes there, and it is refused with `input_full`. The answer does not say that the program read it. Input has no number, so the server finds a drop by its length: when a person types so many bytes at the same moment and loses them, the agent can hear `input_full` for a text that arrived. So look at the screen before you send again. After `no_answer` or `no_worker`, nobody knows, so do not send it again.
- **`pane.wait`** answers when the program has ended, and at once when it ended before. The result is `exit`: a code, a signal, or `unknown`. With `timeout` (a number of seconds, or a text such as `30s`, `5m`, `1h`), it is refused with `time_limit` after that. An end by `pane.end` counts too, although the pane is gone then. When the worker is lost, nobody knows how the program ended (`no_worker`). The program can leave processes that go on.

**`kea wait`** ends as the program did, so a script can use it as if it had started the program itself:

| Exit code | What |
| --- | --- |
| 0 to 255 | The code of the program |
| 128 and the number | A signal ended it, such as 137 for `kill` |
| 124 | The time was over: the program still runs, or its machine was not reached |
| 125 | Kea could not wait, or nobody saw how it ended |

A program can also end with 124, 125, or more than 128 by itself. Where that counts, take `--json`: the result `{"exit":{"code":124}}` goes to stdout, and an error goes to stderr. `env`, `timeout`, and shells have the same numbers.

**Why two commands, and words such as `ctrl+c`:** `tmux send-keys` takes text and names in one list, so a text that is also a name (`Enter`) needs an option, and a wrong name is typed as text. Here a text is always text, and a wrong name is an error. `kea send` stays free: it is the name for a message to a pane.

### The status of a program

- **A program says what it does with the [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status)** (OSC 7501), on its own terminal: `ESC ] 7501 ; state=blocked:kind=permission ESC \`. The states are `idle`, `working`, `blocked` (`kind`: `permission`, `question`, or `auth`, optional), `done`, and `error`. `state=clear` takes the status away. A program that asks (`ESC ] 7501 ; ? ESC \`) hears which ones there are.
- **The terminal library reads and checks a report.** One that breaks a rule of the protocol, or is too long, changes nothing.
- **A pane has one status: what the program says of itself.** A report with an `id` is about a part of it, such as a helper of Claude Code, and is skipped. `app`, the name of the program (up to 32 letters, digits, and `_.+-`), is kept with the status. `msg`, one line of text, is kept while it is `blocked`, as `asks`: what the program asks the person, at most 120 characters, without control and invisible characters. It is only to show, and never in a file of the server. `title` and `progress` are not kept.
- **The model** of an agent is not in the report: its link says it with `agent.model` (`pane`, `model`: up to 40 characters that are safe to show, such as `Opus 5.6`; empty takes it away). The server shows it as `model` of the status, and drops it when the status goes. It is not saved: the link says it again with each turn, and when the server is back. The links for Claude Code and Pi do this. Codex has no link, so its model is not known. An older server does not know the command, and an older client skips the field.
- **How full the conversation is** goes the same way, with `agent.context` (`pane`, `tokens`, `window`: each from 1 to 1000000000). The status then has `context`: `tokens`, `window`, and `percent`, from 0 to 100, which the server counts. Without both numbers, the command takes it away: the link says so for a new conversation in the same pane, and after a compaction, until the next answer of the model. `window` is where the agent compacts by itself when it says that, as Claude Code does, and else that of the model. The links for Claude Code and Pi do this, with each turn and to a new server. What nobody knows is left out, and is never 0. A caller of another machine sees it where it sees the model.
- **It goes away when the program ends**, at a full reset of the terminal (`ESC c`), and, unless it is `done` or `error`, when a shell in the pane begins a new prompt (OSC 133): then the agent is gone, also when it was killed. A shell that does not mark its prompts leaves the status of a killed agent there.
- **`agent.list`** (`kea agents`) has each pane with a status: `project` and its `name`, `tab` (left out for a hidden pane), `pane` and its `pane_name` (left out when it has none), `state`, `kind`, `app` and `asks` (left out when the program did not say it; `asks` also for another machine with less than `control`), `model` and `context` (left out when nobody said it), `since`, and `role`: `{"orchestrator": {}}`, with `helps` when it also has an open task of another agent, or `{"helper": {"task": 28, "from": 7}}`, without `from` when a pane of another machine gave the task. It is left out for one that is neither. A pane that never reported is not in it. It has all that programs reported before. When the server cannot read all output within 5 seconds, a notice says so.
- **It is not saved.** After a restart, the server reads it again from what the worker kept: from the output, with its time, or from the [picture](#pictures-for-the-next-server), without. `since` is then left out. A report in output that the server had to skip is lost until the next one.

### Screens of terminals

- **The server has the screen of each terminal in a pane**, also of a hidden one and of a program that has ended. It makes them from the output that the workers keep, so they are there again after a restart. Each has up to 10,000 rows from before the screen, or fewer when they are wide and full of colours.
- **`pane.capture` with `picture`** is only for the view of a plugin: the answer has a PNG of it in `png`, in base64, of at most 3 MiB, and no rows. `theme`, `width`, `height`, and `state` say how. The server never writes the file that `picture` names: `kea` does.
- **`pane.capture`** reads one as text. It has all output that the server got before. After a restart, it waits until the server has read what the worker kept. When that takes more than 5 seconds, or the worker says nothing, it is refused with `no_answer`. A pane without a terminal is refused with `no_terminal`, and one whose worker is gone with `no_worker`.
- **A full-screen program**, such as an editor, has a screen of its own, and `alternate` is then true. `screen` is that one, and `lines` are the rows of the normal screen behind it. They come back when the program ends. In the middle of a sequence that is longer than 1 MiB, such as a large image, these rows cannot be read: `lines` is empty, and the optional `lines_hidden` is true.
- **`lost`** is true when some output is missing on the screen: the worker had to drop it while no server was there, or it was [too costly](#output-that-costs-too-much). The text can then be wrong until the program draws all of it again. The server cannot know when that happened, so `lost` stays true as long as this server runs. The next one reads again what the worker still has, and says it only when something is missing there too.
- **The text has no characters that do something to a terminal:** no control characters (U+0000 to U+001F, U+007F to U+009F), also in the title, and none that turn the direction of text or end a line (U+061C, U+200E, U+200F, U+2028 to U+202E, U+2066 to U+206F). A screen shows all text from left to right, so with them a reader would see something else than the screen. Those that join emoji and letters stay.
- **An answer has a limit.** When the rows do not fit, the oldest are left out, and `left_out` says how many.
- **The server answers what programs ask their terminal**, such as the place of the cursor. It answers only while it follows the program: never a question from before it connected to the worker, and none older than 1 second. A question about the size in pixels gets no answer yet. A program that asks if the terminal can draw [images](#images) hears yes.
- **Programs have the colours of the window that had the keys last**, on the whole machine and not for each pane. A window says its look with [`window.look`](#the-look-of-a-window). When it closes, the look stays, until another one says its own or gets a key. No window said one since the server started: a question about text, ground, cursor, or light or dark gets no answer. It is not saved, because each window says it when it connects.
- **What a program can ask:** the 16 colours and those after them (OSC 4), text, ground, and cursor (OSC 10, 11, 12), and light or dark (`CSI ? 996 n`, with the answer `CSI ? 997 ; 1 n` for dark and `; 2 n` for light). With the mode 2031 it hears that answer by itself when the look changes, and once more after a restart of the server. Colours that it changed itself stay its own, and a reset (OSC 104, 110 to 112) gives those of the window.
- **Any program of the same user can read any pane, type into it, and give it another size**, until access levels (See, Read, Control) come. The only limit now is the folder of the profile, which only the user can open.
- **`pane.reset`** starts an empty screen. Nothing that was written before comes back, also not after a restart or a crash, and `lost` is true. After a restart or a crash of the server it can be false again, although the old text is still missing. The program is not told. The new screen keeps what the program set: its modes, and how keys are encoded. So a full-screen program draws again when its size changes. When the screen was `off`, or the server ended before the worker had a picture of the new screen, nobody knows these. A program that hears its size by a mode (2048), such as Neovim, may then have to be started again. For a screen that was `off`, a notice says so. The worker times output in pieces of up to 250 ms, so some that comes right after the reset can be left out too.

#### Images

A program can show images with the [graphics protocol of Kitty](https://sw.kovidgoyal.net/kitty/graphics-protocol/), as Claude Code does: a PNG or plain pixels, at a cell or where the program writes the character `U+10EEEE`. The window draws them. `kea attach` does not, although the program heard yes: the answer is of the server, and the same for all that look.

- **An image comes in the output.** A program cannot name a file or shared memory: that is refused, and nothing is read. Sixel, the protocol of iTerm2, and images that move are not there.
- **`image.list` gives the images of a pane,** the oldest first: `number` (from 1), `image` (its [name](#images-of-a-picture)), `width`, and `height`, in pixels as the program sent it. It has each different image once, also when it scrolled away, as long as the terminal keeps it. Of more than 1000, it has the last ones.
- **`larger` in the same answer has the images of the conversation** in the pane, in the same form and in their order: as large as the agent has them, and also those that the terminal lost. An agent often shows only small ones. It is empty when there is no conversation that Kea can read, and an older server does not have it. The server does not say which small one belongs to which: a client compares what they show.
- **`image.open` and `image.close` change nothing in the state:** as `tab.focus` does, they reach the window where a person typed last, with `window.image`. `does` in it is `open` (with `pane` and `image`), `next`, `previous`, `first`, `last`, or `close`. To open one, the tab of the pane is shown first. The view is of the window alone, so the program hears nothing of it, and a window that shows a tab of another machine does nothing.
- **`link.open` opens an address or a file for the person.** It takes `target`: an address with `https://`, `http://`, or `mailto:`, or a path, also with `:20` or `:20:5` behind it. A path that is not whole begins in the first of `folders` that has it.
  - **A text** opens beside the pane `from`, as with `pane.edit`, and the result has its `pane` and `tab`.
  - **For all else,** the window where a person typed last hears `window.link`, with `target` and `is`: `image`, `folder`, or `other`. It has no `is` for an address, and `text` when nobody said `from`: then the window asks again, with a pane. From another computer, a window takes only an address, and an image while it shows a tab of that computer.
  - **With `ask`,** no window hears it, and the result has `is` and `file`, the whole path. The window does this for a click: only it knows where the click was.
  - An older server refuses `from`, `folders`, and `ask`, and a window that is older skips the event.
- **`link.piece`** gives the next bytes of such a file, for a window that shows an image or opens a document of another computer. It takes `file`, a whole path, and `from`, how many bytes came already. The answer is as for [`stream.image`](#images-of-a-picture). It needs the level `control`.
- **An image goes with its text,** and when the program deletes it, or erases the cells or the screen under it. A text from `pane.capture` has blanks in its place.
- **Limits:** 4096 pixels for each side and 8.8 million for one image (a display with 4K). A larger or a broken one is refused, and the program hears it. 64 MiB of pixels for a screen, and a full-screen program has a screen of its own. 256 MiB for all terminals of a server: those with images share it equally. Over a limit the oldest go.

#### Pictures for the next server

A worker keeps the last 8 MiB of output. So the server gives it a picture of the screen (the frame [State](#from-the-server-to-the-worker)) after each 4 MiB of new output, and the worker drops what is before it. A new server begins with the picture, and reads the output after it.

- **At most one each second for a terminal,** and it rests 20 times as long as the last picture took. In a flood of more than 8 MiB between two pictures, a server that is killed leaves a gap, and `lost` is true. A flood that ended has its picture after about a second.
- **A picture is plain terminal output.** It has both screens, up to 10,000 rows before them, colours, the cursor, modes, the scroll region, the title, the status, and the start of a sequence that is not finished. It also has the images of the screen in front, the newest first, up to 4 MiB of them. **Lost on purpose:** other images, the marks of shell prompts, a cursor that a program saved with `ESC 7`, what the alternate screen had before the program left it, and the stack of Kitty keyboard flags: only those that count now are kept, so a program that puts its own on top of others and takes them away leaves none. `lost` is not in it either: the next server says nothing of output that was missing before the picture.
- **Small differences, all rare:** a repeat (`ESC [ b`) right after a picture when the last character was erased; saved modes (`ESC [ ? … s`); a single shift (`ESC N`, `ESC O`) that waits for its character; mode 2027 changed after emoji were written; protected cells; 132 columns; modes 47, 1047, and 1049 mixed; origin mode set before the alternate screen; a cursor that went back from the full end of a row by a tab; whether two parts of a link belong together; whether two rows are one line when the text at their border was erased, which counts only at a new size; and a colour that a program set to the one that the window had anyway.
- **One that does not fit in a frame** (16 MiB) is made again without the rows before the screen, so they are gone after a restart. If that is too large too, the worker keeps the picture before. That takes about 390,000 cells that all have other 24-bit colours for text and background. A screen of 500 columns and 150 rows has 75,000 cells, and one of the largest size, 1000 and 500, needs 21.5 MB when it is full of them. In the middle of a sequence that is longer than 1 MiB there is none.
- **No question is answered from a picture**, or from the output that a new server catches up with.

| 80 columns, 24 rows, and 10,000 rows before | Size | To make | To read |
| --- | --- | --- | --- |
| Plain rows | 0.8 MB | 4 ms | 5 ms |
| A colour for each cell, whole | 23 MB, too large | 140 ms | |
| The same, only the screen | 0.06 MB | 0.4 ms | |

The worker keeps one picture for each terminal in its memory, in place of the output before it.

#### When the terminal engine crashes

The library ends the whole server when it finds a mistake of its own. The next server would read the same output and end too. So before each piece of work, the server writes to `screen-at-work` for which terminal it is, and clears that after it. A server that starts and finds the mark counts a death for that terminal. The count is in the `screen` of the [terminal](#the-state), and on disk before the library gets anything.

| Death, at most 10 minutes after the one before | `screen` | The next server |
| --- | --- | --- |
| 1 | `{"once":{"died":…}}` | Reads everything again |
| 2 | `{"twice":{"died":…}}` | Takes the picture, or an empty screen when there is none, and skips all output until now. `lost` is true. When the worker has a new picture, this becomes `{"recovered":{"died":…}}`, and servers read normally |
| 3 | `"off"` | Has no screen. The program goes on, but its questions get no answer, and its worker drops old output by itself |

- **A death right after a reset** switches the screen off at once, because the steps before that would read output from before the reset again. "Right after" is until the worker has a picture of the new screen, so until the first output after the reset. The price: one `kill -9` in that time, while the server works on that screen, does the same. `pane.reset` brings it back.
- **While it is `off`**, `pane.capture` is refused with `no_screen`, and says how to get a screen back: `pane.reset`. `screen` is then `"reset"` until the worker has a picture of the new one, and after that the field is gone.
- **A later death is a first one again.** `died` is on the clock of [the time of output](#the-time-of-output).
- **`kill -9` counts too**, when it comes while the server works on a screen, because nobody can tell the two apart. In a flood that is likely. Three of them within minutes switch the screen off, and `pane.reset` brings it back. So does every other signal that ends the server, such as Ctrl+C on `kea serve`. `server.stop` never counts.
- **When the disk cannot save the count**, the screen is off, so that nothing can go on for ever. The server tries again each 5 seconds to save that, and then the screen stays off for the next servers too, until a `pane.reset`.
- **A call that never ends** ends the server too, when it used 10 seconds of processor time. The longest honest one that we measured, at the sizes that are allowed, took 0.35 seconds. Only the time on a processor counts, so a server that was stopped or a machine that slept goes on. A call that waits without using a processor is not found.
- **Nobody starts the server again by itself.** The next command does. Until then, no program gets an answer, and the programs go on.
- The environment variables `KEA_TEST_SCREEN_ABORTS` and `KEA_TEST_SCREEN_HANGS` name bytes on which a server crashes or hangs. They are only for tests.

#### Output that costs too much

Normal output (text, colours, random bytes) takes the terminal library 5 to 40 ns for each byte. A few sequences take far more: a character that is repeated 65,535 times about 6 µs for each byte, a reset 38 µs, and a change to 132 columns and back 250 µs, or 1,800 µs with 10,000 rows full of colours. A program that writes only these can write in one second what the library needs minutes for.

- **The terminals take turns,** 5 ms each, so such a program does not stop the others.
- **It loses output on its screen,** or its worker would wait, and with it all programs of the project. The server counts the time above 250 ns for each byte, as long as more output waits. After 1 second, it skips what waits, except the newest 1 KiB. If it goes on like that, the server skips again after each 50 ms, until 1 second passed without a skip and nothing waits.
- **What a person sees:** the flood jumps, `lost` is true, and what comes after the flood, such as the prompt of the shell, is there. The program itself loses nothing and is not stopped, but a question in the skipped output gets no answer.
- **Normal output is never skipped,** however long it goes on and however busy the machine is: only the time on a processor counts.

### The state

`machine`, `run`, `revision`, `projects`, `order`, `bottom`, `folded`, `workers`, `statuses`, `seen`, `questions`, `tasks`, `notifications`, `footer`, and `computers`. The words are those of the [architecture](architecture.md#2-the-model).

| | Fields |
| --- | --- |
| Project | `id`, `name`, `folders`, `tabs`, `hidden`: the panes that no tab shows, and `worker`, optional: the ID of the process that holds its programs |
| Tab | `id`, `name` or null, `layout` |
| Layout | `{"pane":<pane>}`, or `{"split":{"axis":…,"parts":[…]}}` |
| Part | `share`, `layout` |
| Pane | `id`, [`name`](#names-of-panes), optional, `folder`, `content`: `"empty"`, `{"terminal":…}`, `{"editor":…}`, and [others later](#choices-that-can-grow) |
| Terminal | `program`: its ID on the link to the worker, `command`, `state`, `interactive`: true for a [shell to type into](#is-the-shell-idle), else left out, and `screen`: [what is wrong with its screen](#when-the-terminal-engine-crashes), left out when nothing is |
| Editor | `program`: the ID of its Neovim, which other panes can have too, `command`: its path, `root`, optional: the folder of the project that it is for, or a worktree of a repository there, `state`: of the Neovim, as for a terminal, or `{"restarting":{"pid":…}}` (it is to end, and another one starts for the same panes) and then `"starting_again"`, `file`, `unsaved`, optional: `true` while that file has text that is not saved, `help`, optional: `true` when it is a page of the help, `review`, optional: which file of a review it shows, in words for the header, `reviews`, optional: the pane is for a review of the worktree `root`, compared `with` `"main"` (where the branch left it), `{"since":"HEAD"}`, or `{"commit":"<ID>"}` (only what that one changed), and `window`: `{"opening":{"line":…}}` or `"open"` |
| Hidden pane | As a pane, and `was`, optional: `tab`, `beside`, `direction`, `share`, and `stale`, optional |

- **The `state` of a terminal** is `"starting"`, `{"running":{"pid":…}}`, `{"ended":…}` (as in [the states of a program](#the-states-of-a-program)), `"ending"` (somebody ended the pane, and it goes when nothing is left), or `"lost"` (its worker is gone, and nobody saw the end). It is what the server last knew. If the worker can confirm it is in the state of the worker. The arguments are not in it, because they can hold secrets.
- **A worker** has `id` (8 hexadecimal digits), `project` or null, `state`, and `others`: its programs that no pane has, as in [the list of programs](#the-list-of-programs). When a project has the worker, each program in a terminal gets a hidden pane instead, so these are only those without a terminal, such as a Neovim whose pane was lost with the state, those that cannot be read, and those for which the state has no room. `left_out`, optional, says how many more of them there are: `others` has at most 256 KiB as JSON for one worker, and 1 MiB for all, so that the state always fits in a message. Its `state`:

| `state` | What |
| --- | --- |
| `"connecting"` | It starts, or the server looks for it |
| `{"running":{"pid":…}}` | It works |
| `{"orphan":{"pid":…}}` | It works, and no project has it, such as after the saved state was lost |
| `"silent"` | It lives, and does not answer. The server goes on waiting. |
| `"foreign"` | It lives, and belongs to another server. This one leaves it alone. |
| `{"too_old":{"pid":…}}`, `{"too_new":{"pid":…}}` | Its [version](#do-two-versions-fit) does not fit |

- **`statuses`**, left out when there is none, has [what programs say that they do](#the-status-of-a-program), one for each pane with a status: `pane`, `state`, `kind`, optional, `app`, optional, and `since`, optional, in seconds since 1970.
- **`seen`**, left out when there is none, is [the editor that agents see](#what-agents-see-of-an-editor): `pane`, `file`, `folder` (of the project) and `cursor`, both optional, and `selection`, optional, with `kind` (`chars`, `lines`, or `block`), `start`, and `end`.
- **`questions`**, left out when there is none, has [each question that waits for the person](#questions), the oldest first: `id`, `pane`, and `typed`, optional (true: the person typed the command that asks). What it asks is not here.
- **A project** that is not local has `"local": false`, and `cloud`: its ID in the Cloudflare account of the person, the same on each computer. The number of the project is not the same. A local one has neither, as each project of an older server.
- **A task** of such a project that a pane of another computer does has `does_there`, in the form of `from_there`. Its `pane` is then the number there, and none of this machine.
- **A project** has `stage` = `archiving` or `archived` when it is put away, `removing` or `removed` while it goes for good, and else no `stage`. The state has archived ones too, with their tasks, so each client leaves them out by itself. One from before this shows such a project without tabs.
- **`tasks`**, left out when there is none, has [each task](#tasks), the oldest first: `id`, `project`, `title`, `from`, optional (the pane that gave it), or in its place `from_there` for a pane of another machine (`machine`, `host`, `pane`, `name`, `app`; an older client reads it as neither), `gave` and `does`, optional (who is in the pane of this machine that gave it, and in the one that does it: `name`, the one of the pane or of a tab with only this pane, and `app`, the agent, both optional; when the task is done, who was, also when the pane is gone; `is_private`, optional, says that the pane is of another project, and that one is local: then no other computer gets this), `since`, `no_agent`, optional (true: nothing runs in the pane that does it, or only a shell in the place of the agent that ended), and `state`: `next`, `working` with `pane`, `waits` with `pane` and `on`, or `done` with `pane`, optional (the one that did it). `on` has `for`: `task` with the number `task`, or `person` or `outside` with `title`, and with `question` when an answer in the thread lets it go on. `entries` and `questions`, both left out at 0, are how many entries its [thread](#the-thread-of-a-task) ever had, and how many questions in it are open. Long texts are not here.
- **`order`**, left out when nobody ordered them, has the keys of the projects as the sidebar shows them, also of other machines. The key of a project is its ID in the account (`cloud`), or for a local one `<machine>:<id>`. Only compare them. A project that is not in it comes after the others, and a key can name a project that is gone or away. `project.move` changes it. A window takes the order of the server of its own machine.
- **`top`**, left out when there is none, has the keys of the projects that the person fixed to the top of the sidebar, in their order there. A key is in one of `top`, `order`, and `bottom` at most, so an older window shows these after those of `order`. `project.move` with `fixed_top` puts one there. Its `top` is the top of the list.
- **`bottom`**, left out when there is none, has the keys of the projects that the person fixed to the bottom of the sidebar, in their order there. None of them is in `order`, so an older window shows them last. `project.move` with `bottom` puts one there, and one that is not local any more, or is from now on, stays there with its new key.
- **`folded`**, left out when there is none, has the keys of the projects that are folded at the top and in the list. `project.fold` changes it. Which one at the bottom is open is not here: that belongs to the window.
- **`footer`**, left out when there is none, has what plugins say in the header of the pane that has the keys, by their names: `plugin`, `text` (at most 30 characters, safe to show), `level` (`info`, `warning`, `error`), `project`, optional, and `ring`, optional. With `ring`, a window draws a ring in the foot of its sidebar in the place of the text: `share` is how much of it is full, in 1/10,000, and `about`, optional, is what shows over it, with at most 4 lines of 40 characters. An older client shows the text. A plugin has one at most for the machine, and one for each project. A window shows the one for the project in front, or else the one for the machine. It is not saved. It changes once a second at most.
- **`computers`**, left out when there is none, has the other computers of the person's Cloudflare account: `machine`, `host`, and `seen`, left out when it was never connected with this one: when it last was, in seconds since 1970. While it is connected, `seen` can be the beginning of that. It is saved, so it is there after a restart and without a network.
- `axis` is `row` (from left to right) or `column` (from top to bottom). A split has at least two parts, and none of them is a split along the same axis. Splits are at most 16 deep, and a tab has at most 256 panes.
- **`was` is the place that a hidden pane left**, and only a hint: its tab and panes can be gone. `beside` is the first and the last pane of the part that got its space, `direction` is the side of that part where the pane was, and `share` is its own part of the space of both, in 1/10,000. The server leaves `was` out when the pane was alone in its tab, or when the state would get too large. `stale` is true when a pane that was hidden before this one came back into the tab since: the space of that one can be in `share`, so it does not count any more.
- `share` in a layout is in 1/10,000 of the split. All shares of a split together are 10,000.
- **An ID is a number** that the server gives once: never to two things, and never again. An ID and a revision are at most 2^53. A change that needs a higher one is refused with `no_room`.
- The whole state is at most 2 MiB as JSON. A change that goes above it is refused with `no_room`.

### Streams

A stream shows one terminal to one client: a picture of its screen, and then its output as the program writes it. It also takes input for the program. One connection carries commands, events, and up to 256 streams at the same time.

| Kind | Content | From |
| --- | --- | --- |
| 6 | Output: stream (8), bytes | server |
| 7 | Input: stream (8), bytes | client |

**`stream.attach` begins one.** `stream` is a number that the client chooses, higher than each one before on this connection. `pane` is an ID, a [name](#names-of-panes), or what the program has in `KEA_PANE`. `size` is the client's [size](#from-the-server-to-the-worker); without it, the client only looks. `from` is the `KEA_PANE` of the client itself: when it names the same pane, the answer is `own_pane`, because a terminal that shows itself never stops writing. The other messages have no answer. One for a stream that is over is skipped, because the two can meet on the way.

| From the client | `params` | What |
| --- | --- | --- |
| `stream.resize` | `stream`, `size` | The client has a new size |
| `stream.show` | `stream` | It wants the whole screen again |
| `stream.taken` | `stream`, `bytes` | All output that it took, from the start of the stream |
| `stream.detach` | `stream` | It wants no more. The program goes on. |

| From the server | `params` | What |
| --- | --- | --- |
| `stream.screen` | `stream`, `size`, `bytes`, `lost` | **An empty terminal of this size begins here**, in the place of all before. The next `bytes` bytes of output are the picture. `lost`: some output is [missing](#screens-of-terminals) in it. |
| `stream.size` | `stream`, `size` | The output from now on is for this size |
| `stream.ended` | `stream`, `exit` | The program ended, and this was all its output. The stream goes on: a process that is left can still write. |
| `stream.taken` | `stream`, `bytes` | All input that the worker has, from the start of the stream |
| `stream.input_dropped` | `stream`, `bytes`, `reason` | So many bytes did not reach the program |
| `stream.over` | `stream`, `reason`, `why` | Nothing more comes: `no_such_pane`, `no_worker` when the worker is gone, `no_screen`, `stopped`, or `invalid_request` when the client broke a limit |

**The first `stream.screen` can take a moment**, when the server still reads what the worker kept. The answer to `stream.attach` can too: for a pane whose program still starts, it comes when the program runs. So a client can attach as soon as an event names a pane.

#### Flow control

- **Each direction of each stream has a window of 64 KiB** (65,536): so many bytes may be on their way that the other side did not take. The sender then waits. `stream.taken` opens the window again. Say it at least after each 16 KiB, and say the sum and not the difference. The picture counts too. The server also says it for less when it has nothing else to send in the stream, so that a client that loses the connection knows if its last keys arrived.
- **Take bytes when you are done with them,** not when they arrive. That is what tells the server that a client is slow.
- **A client that sends more input than its window** loses that stream (`invalid_request`), and nothing else.
- Commands, events, and input never wait for the output of a stream. An output frame of the server has at most 16 KiB, so that nothing waits long behind it. The stream that the client typed into last gets every second turn, and the others share the rest.

#### A client that is too slow

**It misses steps, and never the result.** The server keeps at most 256 KiB for a stream that its client did not take. When more comes, it drops all of that. When the client took nearly everything that is on its way, the server makes a new picture, and sends `stream.screen` and the output after it. So the client jumps to the present screen. What scrolled by in the meantime is not in it: a picture has the screen, and no rows before it. [`stream.earlier`](#earlier-rows) gives them, and `pane.capture` with `lines` has them as text. A picture that began always goes out whole, or a very slow client would never see one. At least 50 ms are between two pictures.

It stops neither the program, nor another client, nor its own commands. The most memory for one stream is 256 KiB and one picture.

A client that takes nothing at all from its connection gets no answers either: the server then stops [reading its requests](#the-link-to-a-client).

#### Earlier rows

**`stream.earlier` gives the rows from before a picture**, in parts, from the newest. So a slow link carries them only when somebody scrolls back. The window asks when a person first does that, also when it has many rows of its own, and then whenever fewer than 500 rows are left above those that show.

| Field | What |
| --- | --- |
| `picture` | Which picture of the stream: the first `stream.screen` is 1 |
| `part` | Which part: 0 is right above the picture, 1 right above part 0, and so on. One that came can be asked for again. Then the next one is above the new answer |
| `rows` | The most that it wants now |

The answer has `rows`, how many came; `output`, which writes them into an empty terminal of `cols` columns, the oldest first, with their colours; and `more`, how many older ones the server still has above these (0: none). So the `rows` of all parts and the last `more` together are all rows before the picture, and a scroll bar has its right size from the first answer on. `goes_on` is true when the line of the last row was too long and goes on in the row below it, so a client can copy it as one line. It is left out when it is false, and an older server never says it.

- **At most 500 rows and 64 KiB of output are in one answer,** whatever the client asks for. When the rows are longer, fewer come. One row that alone is longer comes as plain text, and cut there. So nothing waits long behind it: 64 KiB take a quarter of a second at 2 Mbit/s.
- **The place stays right while the program writes.** The server marks the text right before the picture and before each part, and the mark moves with it, also when a new size wraps the rows in another way. So the next part ends where the last one begins, at every size.
- **At a new size, keep them and wrap them again,** as the screen does. A part begins with the begin of a line (when one line alone has more rows than a part, it does not). An answer with other `cols` than the terminal has is from before the new size: write it into a terminal of that width, and then give that one the new size. Its `more` counts rows of the old width.
- **In a larger pane, the server fills its screen with older rows,** and a client that got only the screen does not have them. The window then asks for a new picture (`stream.show`), when nobody reads older rows in it.
- **`more` is 0 and nothing comes** when the program cleared them (`ESC [ 3 J`, as `clear` does), or when they were older than the 10,000 rows that the server keeps. The client cannot see this for rows that it holds. The window drops them when nobody looks at them and the program writes something. It also drops them when its own screen has dropped the row below them, because then lines are missing between the two.
- **`more` can get smaller than the client expects,** when the server drops its oldest rows between two answers. The newest answer is right, and the scroll bar of the window takes it at the next move of the text. Output moves the bar only then too.
- **`no_screen`** refuses it for a picture that is not the last one, while a full-screen program covers the rows, for a picture that began under such a program, and for a `part` without the one before it. When it began under such a program, ask for a new picture (`stream.show`) when the program is gone.
- **After a restart of the server,** there is what [the worker kept](#pictures-for-the-next-server): up to 10,000 rows, or none when the picture with them did not fit in a frame.
- An older server refuses the method with `unknown_message`. Then a window can scroll back only to its first picture.

#### Images of a picture

**A `stream.screen` only names its [images](#images),** so its text never waits for them. The output after it has the new ones whole. In the place of its PNG, such an image has the text `kea image <name> <width> <height>`. The name is 32 hexadecimal digits, made of the pixels: the same image has the same name in each pane and on each machine. The rows of `stream.earlier` name theirs in the same way.

**`stream.image`** gives the PNG of one that the client does not have. `stream` says where it was named, `name` is the name, and `from` how many bytes came already. The answer has `bytes`, the next ones in Base64, at most 64 KiB of the PNG, and `more`, how many come after them. The window asks when it draws the image, so one that nobody looks at is never sent.

- **It also gives an image from `larger`** in [`image.list`](#images), as its file is in the conversation: a PNG or a JPEG. Its name is made of the bytes of that file. Only the conversation of the pane of this stream counts.
- **`no_screen`** refuses it when the program took the image away, or when it had to go for a newer one.
- **A client that does not know the names** shows nothing there: the text is no PNG. An older server names none, and refuses the method with `unknown_message`.
- When a picture comes while a program sends an image, half of that is missing. So the server makes another picture when all of it is there.

#### Who gives the size

**The client that used the pane last**, among those that gave a size. To use it is to attach, to type, or to change the size. A client that only looks never gives it. When the one that gave it goes, the one before it does. When the last one goes, the pane keeps its size. `pane.set-size` holds until a client uses the pane. All others get `stream.size`, and must draw a terminal that is not as large as theirs.

#### Questions of a program to its terminal

The output has the questions that a program asks its terminal, such as the place of the cursor. **The server answers them, and a client must not.** One that writes the output to a real terminal takes them out first, or the program gets two answers. [`kea attach`](#what-passes-in-kea-attach) does so.

#### Input

- Input is bytes, as a terminal sends them. They go to the program in their order, with no change. Which bytes a key or the mouse has depends on the modes that the program set. They are in the picture and the output, so the client makes the bytes, and nothing for a mouse that the program did not ask for.
- When the program does not read, the worker drops what does not fit, and `input_dropped` says so, with the [reason](#reasons) of the worker. When several clients type into one pane, it goes to the one that used it last, because the worker does not know whose it was.
- **When the connection ends, nobody knows if the last input arrived.** Do not send it again. Only the release of a mouse button is sent again: without it the button stays down for the program, and a second one does nothing.

#### Streams of editors

**`editor.attach` begins one,** with `stream`, `pane`, and `room`. It is a stream as above: the same kinds of frames, windows, and `stream.taken`, and the same rules for a slow client. It has a method of its own, because `stream.attach` promises the bytes of a terminal. `room` is what the client has for it, in cells: `size` of the pane, and `area` of the whole tab, each with `cols` and `rows`. Without it, the client only looks. `draws` is optional, and names what the client draws itself: `command_line`, `messages`. A pane without an editor is refused with `no_editor`. An older server refuses the method with `unknown_message`.

| From the client | `params` | What |
| --- | --- | --- |
| `editor.resize` | `stream`, `room` | The client has a new room |
| `editor.pasted` | `stream`, `paste`, `text` | What its clipboard has. Empty when there is no text, or the client does not give it. |
| `stream.show`, `stream.taken`, `stream.detach` | | As for a terminal |

| From the server | `params` | What |
| --- | --- | --- |
| `stream.screen` | | **An empty picture begins here**, in the place of all before |
| `editor.copied` | `stream`, `register`, `text` | Neovim copied this |
| `editor.list` | `stream` | Neovim opened a list: show [a picker](#the-other-sources) with it |
| `editor.link` | `stream`, `url` | The person opened this link with `gx`. Open it on the machine of the client, but only `http` and `https` |
| `editor.paste_wanted` | `stream`, `paste`, `register` | Neovim waits for the clipboard. Answer with `editor.pasted` and the same `paste`. |
| `stream.taken`, `stream.input_dropped`, `stream.over` | | As for a terminal. `ended`: Neovim has ended. `no_answer`: Kea lost its connection to a Neovim that can still run, and tries again, so attach again. `no_such_pane`: the pane is gone. |

**The output is Neovim's own `redraw` messages** ([MessagePack-RPC](https://neovim.io/doc/user/api-ui-events/), `ext_linegrid`, `ext_multigrid`, `ext_hlstate`), cut into frames anywhere. The whole picture is written as the same events, so one reader is enough: `kea_nvim::view::Follower`. Draw at each `flush`, and only then.

- **It has what this pane shows:** the grid of its own window, and each float that stands on Neovim's whole screen or on this window. The windows of other panes are not in it. Of grid 1, the whole screen, only the size comes, because nobody sees its text. A grid that the pane does not show any more gets `grid_destroy`.
- **One event is Kea's own:** `kea_pane` with `[grid, is_current, waits, records]`. `grid` is the one of the pane's own window, or nil when Kea has no picture of it yet. `is_current`: this pane has the keys of its Neovim. `waits`: Neovim waits for a key, and draws nothing until it comes. **Nil and `waits` together** mean that there is no picture until somebody ends what Neovim waits for, such as a command that was half typed when the server ended. Say so, and do not draw an empty pane. The question can come as data or as rows, see below. The keys work. `records` is the register that Neovim records the keys into (`q`), or an empty text.
- **Another one is `kea_folds`** with `[window, lines]`: how many lines each closed fold has that this window shows, from top to bottom. In the grid, such a fold is a row with the highlight `Folded`, and has only the text of its first line. The window is the second value of `win_pos` and `win_viewport`, there as an extension value.
- **The command line is `kea_command`**, for a client that says in `draws` that it draws it: `[sign, prompt, in_command, text, at, pending, list, matches, has_more, before]`, whole each time it changes, and `[]` when it closes. `sign` is `:`, `/`, `?`, or `=` (after `Ctrl+R =`; `in_command`: over a command). `at` is the place of the cursor in the bytes of `text`. `pending` is the sign of a key that Neovim waits for, such as `"`. `list` is nil or `[source, all, before, chosen, rows]`: what can take the place of the text, from the `completion` of Neovim, `files` when those are names of files (a folder has a `/` at its end), or the `history`, at most 50 rows around the chosen one. `matches` is how many places have what one searches. It comes only when a person sees it: a mapping that types a whole command sends nothing. Its keys go to the pane as all others.
  `before`, the last value, has the lines before it of a command that takes several, such as `:function`.
- **What Neovim says and asks is `kea_notes`, `kea_question`, and `kea_foot`**, for a client that says in `draws` that it draws `messages`. Each comes whole when it changed.
  - `kea_notes`: the last 10 notes of this pane and all that offer something, the newest at the end, each `[number, level, title, times, offer, text, details]`. `text` is at most two short sentences and `details` is all else, such as the words of a program: both can be empty, and an older server sends neither, with all of it in `title`. `level` is `progress` (it stays until it is done, and its number is 0), `info`, `warning`, or `error`. `number` grows with each new note, and `times` counts the same one in a row. `offer` is what the person can do about it, or nil: the number of a buffer with unsaved text that no pane shows (`["show", buffer]` brings it back), `"restart"` after a change of the setup (`["restart"]`), or `"kea_colours_<buffer>"` for the finer colours of its language (`["colours", buffer]`). It comes at most 10 times a second, and a client that comes new gets no note that is older than 10 seconds, but for those with an offer. Such a note goes when its offer has no sense any more, such as when its buffer is gone. The server decides what is a note at all: `shows` in `crates/kea-nvim/src/talk.rs` is the one table.
  - `kea_question`: `[number, says, kind, …]`, or `[]` when none is open. `choice` and `replace` (`:s///c`) have `[[label, key], …]` and the place of the first choice. `text` and `secret` have the text and the place of the cursor in its bytes. The letters of a secret never leave Neovim: its text is only `*`.
  - `kea_foot`: `[keys, found]`, the keys of a command that is not whole, and nil or `[this, all]` for the match of a search.
  - **Such a client answers a question with choices only by `answer`.** The server drops its keys while one is open: somebody typed them before they saw it.
- **Another client gets all of this as rows** in a grid of messages (`msg_set_pos`), with the cursor in it, until the next key.
- **The card at a word is `kea_card`**, also for a client that draws `messages`: `[number, is_entered, [row, from, to, last], parts]`, or `[]` when none is open. The place is that of the word in the grid of the pane: its first row, the first and the last column there, and its last row. The same number again has more parts, below those of before. Each part is one of:
  - `["found", severity, text, from]`: a diagnostic. `severity` is 1 for an error to 4 for a hint, and `from` its source and code.
  - `["fixes", first, [title, …]]`: what one can do about it, with the number of the first one.
  - `["give"]`: a row to give what is wrong to an agent (`editor.give`), below the fixes.
  - `["said", text, is_plain, is_long, highlights, marks]`: the text of a language server, in Markdown. `highlights` are `[name, bold, italic, underline]`, and `marks` are `[from, to, highlight]` for the code in it, in bytes of the text. **Nobody checked this text:** draw it, and start nothing for it.
  - `["call", form, about, argument, nth, of]`: alone in its card, the function that one calls. The place is then from the name of the function to the row that one types in. `form` is the text of the signature, and `about` has a part `said` for each argument, which can be empty. `argument` is `[number, from, to]` for the one at the cursor, from 0, with its bytes in the form, or `[]`. The form is number `nth` of `of`.
- **The menu of a completion is `kea_menu`**, also for a client that draws `messages`: `[row, col, all, before, chosen, rows, typed, most, about]`, or `[]` when none is open. The place is the begin of the word in the grid of the pane. `rows` are at most 50 around the chosen one, each `[text, kind, from, is_old]`. `all` is how many there are, `before` how many come before these, and `chosen` a number among all of them, or nil. `typed` is what the person typed, without what a chosen row put there. `most` is `pumheight`: so many show at once, or 0. `about` is what one knows about the chosen row, as the parts of a card. It can come later than the row. The keys go to the pane as all others. **A client that draws no `messages` gets no menu**, as it gets no card.
- **What can follow a half-typed command is `kea_hints`**, also for a client that draws `messages`: `[[keys, says, is_quiet], …]`, or `[]`. `says` ends with `+3` when three keys can follow that one. `is_quiet`: nobody wrote what it does, so `says` is its command. It comes at once, so wait a moment before you show it.
- **A Markdown file as a page is `kea_page`:** `[window, part, …]`, one event for each part. Lines and bytes count from 0. The client draws the page from the text, and Neovim keeps the cursor.
  - `"on", row, tick`: a page begins, with the cursor in this row of the pane. `"off"`: the source is back. A key that changes the text does that too.
  - `"text", tick, from, gone, lines, at`: from line `from` on, `gone` lines go and `lines` come, and `at` is the cursor then, as in `"at"`. `tick` is the number of this text. It grows, and no other page has the same.
  - `"at", [line, byte, selects, line, byte, jumps]`: the cursor. `selects` is `v`, `V`, or empty, and the other place is where the selection began. `jumps`: it went by half a page.
  - `"found", [[line, byte, length], …]`: the matches of the search near the cursor.
  - `"colours", tick, highlights, marks`: the code in it, as in `said` of a card.
- **A command that writes several lines is a list:** a window over the pane with a text that one cannot change, where all keys of Neovim work. `q` or Esc closes it. Nothing waits for "Press ENTER".
- **A highlight comes with its meaning** (`hl_attr_define`, its `info`, and `hl_group_set`), and the server decides no colour.
- **The server takes the command line, its completion, and the messages as data** (`ext_cmdline`, `ext_wildmenu`, `ext_messages`), and the menu of a completion (`ext_popupmenu`).
- **Skip an event that you do not know**, also one with `kea_`.

**Where a float stands** (`Screen::placed`): one on grid 1 stands over the area, at the place on the whole screen that `win_float_pos` gives in its last two numbers, where Neovim keeps it inside. One on the grid of a window stands over that pane, by its anchor. Neovim's place on the screen is wrong there, because the pane has another size and place than Neovim thinks. One on another float stands on that one. The order is `zindex`, and then the number after it.

**What gets the next key** (`Screen::keys_go_to`): the pane, a float, the command line, or something that this picture does not have. That is where the cursor is, and the mode.

**How this step does floats:** a float on Neovim's whole screen, such as a picker, stands over the whole tab, and one on a window or the cursor over its pane. So Neovim's screen, which nobody sees, has the size of the tab's area in the window that used this Neovim last. A smaller window clips the float.

**Neovim has one screen, and one size for it.** So it has the area of the client that used this Neovim last, in any of its panes: attached, typed, or changed its room. It is at least 40 by 10, because plugins fail to open their windows on a smaller one, and Neovim keeps it as large as its windows need. A client with a smaller area gets the floats as they are, and clips them. A pane has the `size` of the client that used that pane last, as a terminal. Until a client gives an area, the screen has 240 by 80.

**Input is one MessagePack value in each frame** (kind 7), at most 64 KiB, and all of it goes to Neovim in one order:

| Value | What |
| --- | --- |
| `["keys", [name, …]]` | The names of [`pane.press`](#typing-and-waiting). A character is a key too. |
| `["answer", number, choice]` | The answer to the question with this number: the place of a choice from 0, or nil for none of them (Esc). Another question gets nothing. |
| `["messages"]` | Shows the last messages as a list |
| `["hover", row, column]` | The mouse rests on this cell of the pane, which opens the card of the word there. `["hover"]`: it left the word and its card |
| `["faults", row]` | Puts the cursor on the worst fault of the line in this row, and opens the card with all that is wrong there |
| `["fix", card, number]` | Does what this card offers, and only to the text that it was made for. A card that is gone does nothing |
| `["choose", number, text]` | Takes this row of the menu, from 0 among all of them. Nothing happens when it has another text by now |
| `["ahead", window, tick, half, has_start, has_end, first, last, lines, shown]` | Where the next lines of a page are, so that Neovim goes by them without a question to the client. A line is `[line, byte, line, byte, y]`: where it begins, where the cursor goes in it, and how far down it is. `shown` has a line, a first byte, and the byte after the last one, for each part of the source that one sees. `half` is half of the page. Of another `tick` than that of the text, it counts for nothing, and Neovim goes by the lines of the file |
| `["follow", window, path]` | Opens the file that a link of the page names, in the same pane, and goes to the heading after `#`. Without a file, that is one of this page. Only a file in the folder of the project |
| `["place", window, line, byte, selects]` | Puts the cursor of a page there. `selects`: true selects from the old place, false ends that, and nil leaves the mode |
| `["paste", text, is_last]` | A piece of a paste. Neovim gets all pieces as one, with the last. All together have at most 1 MiB, as a text from the clipboard. |
| `["mouse", button, action, modifier, grid, row, column]` | As `nvim_input_mouse`. `grid` is the one under the mouse, and the cell counts from 0 in it. Grid 0 would reach another window. |

- **`stream.taken` counts an input when Neovim took it.** For a piece of a paste that is not the last, when the server has it: a paste that lost its end is not pasted at all.
- **`stream.input_dropped`** says why it did not: `invalid_params` makes no sense, `no_room` is too long a paste, `no_answer` says that Neovim is busy, that a paste came while it waits for a key, or that somebody else was in the middle of a command in another pane. When Neovim was busy `no_answer`, it can still get the keys.
- When the connection ends, what was not counted can have arrived or not. So do not send it again.

**The clipboard is the one of the person,** on whatever machine they sit. Kea sets `g:clipboard` in each Neovim, after the setup, so also in the place of one that the setup chose. A copy goes to the client whose input came last, if it gave a room, and a paste asks the same one. **What a command types (`pane.press`, `pane.send`), such as one of an agent, never reads or changes the clipboard of a person.** While Neovim still runs what a command typed, or waits for a key after it, the clipboard is nobody's. **Only what runs because of a typed key reaches it.** What runs by itself can be the work of an agent: a timer, a job, or an autocommand when `pane.edit` opens a file. So a plugin of the person that copies later, from a job or a timer, does not reach the clipboard of the system either. `register` is `clipboard` (`+`) or `selection` (`*`).

- Neovim does nothing else while it waits for a paste. After 2 seconds, it pastes nothing and says so. A client that did not answer is not asked again until its next input.
- When no client typed last, such as when an agent types, a paste has what was copied last in this Neovim. So it also has a text that is too long for a client, above 1 MiB or with very many control characters. Neovim says so.
- Of two copies that a slow client did not take yet, it gets only the last one.
- **Two cases remain.** A timer that ends just while a command of the person runs (`:sleep`), between `"+` and the key after it, or while a script waits for a key of the person (`getchar()`), looks like that command. And a mapping that an agent made runs as the person's own when the person presses it.
- **A plugin can ask for a paste** when input of the client runs it, and gets what the client gives. A client can refuse with an empty text, such as while the pane does not have its focus.

#### `kea attach`

Shows a pane in the terminal of a person. Its code is in `kea-client` (`Stream`) and small enough to read as an example.

- `Ctrl+Q` twice within half a second detaches, and does not reach the program. A single one reaches it after that time.
- While another client has another size, it shows a line that says so. A key takes the pane back, and only does that. A single `Ctrl+Q` does nothing there, because it can be the first of two.
- At every end that it can see (detach, end of the program, a signal, a lost server) it puts the terminal back. Its exit code is 0 after a detach, that of the program (or 128 and the number of the signal), or 125 when Kea could not go on. `kill -9` ends it without that: `reset` helps then.
- Then it drops input until none came for 50 ms, for 200 ms at most. An answer of the terminal that was still on its way would look typed to the shell. The slowest that we measured in foot, Alacritty, and Ghostty took 23 ms. Over a slow network it can take longer, so the list below is what counts.
- `SIGTSTP` does nothing, because the shell would get a terminal in raw mode. `Ctrl+Z` is a key for the program.

##### What passes in `kea attach`

**Only what is known to draw passes, and all else is dropped.** Terminals keep getting new questions, so a list of what is bad is never complete. A program can put anything into its output, and an answer of the terminal would be typed into the program, or into the shell after a detach. The lists are in `crates/kea/src/attach/filter.rs`, and the modes in `tty.rs`.

| | Passes |
| --- | --- |
| Text | Valid UTF-8. A byte that is none becomes `U+FFFD`. Of the control characters, only the bell, those that move, and those that choose a character set. |
| OSC | 0, 1, 2 (title), 8 (links), 4, 10 to 19, 104, 110 to 119 (colours, without a `?`), 133 (prompts, without options, because one makes a click type), and 52 when it only sets the clipboard |
| CSI | What moves, erases, inserts, scrolls, or colours, tab stops, margins, the form of the cursor, and how keys are sent |
| Modes | Those that leaving can put back: it is one list for both |
| ESC | What moves or saves the cursor, tab stops, the number pad, and the character sets `B` and `0`. A full reset (`ESC c`) becomes an empty screen, so that the shell keeps its settings, and the person the rows from before. |

**A program in the pane can set the clipboard of the person (OSC 52).** So a copy in Neovim or tmux arrives. But any text that a program prints can do it too, also a file that `cat` shows, so look before you paste into a shell. What the person's own terminal allows still counts: it can refuse or ask.

- It passes only with known clipboards (`c`, `p`, `q`, `s`, `0` to `7`, or none) and whole base64 with its `=`. Empty base64 clears the clipboard. All else is dropped whole.
- The whole sequence can have 1 MiB, which is about 780 KB of text. That is what tmux takes by default. A longer one is dropped, and the clipboard stays as it was.
- A copy is output, not a part of the screen. A client that is too slow gets a new picture in the place of the output that it missed, and a copy in there is lost. The same is true for one from before the attach.

**In the window, the same copy arrives,** also from a pane on another machine, because it comes with the output. Three things differ:

- Only the pane that has the keys can set the clipboard, and only while its window is in front. What another one copies is dropped, and does not come later.
- Empty base64 changes nothing, so no program clears the clipboard.
- `p` and `s` set what the middle button pastes on Linux, and not the clipboard.

**What a person loses in `kea attach`:**

- **Reading the clipboard.** A program in the pane never gets what is in it, in no spelling of the question.
- Images (Sixel, Kitty, and iTerm2). Those of Kitty show in the window.
- Notifications, the progress bar, and the folder of the program, which a terminal uses for a new tab.
- A program cannot change the size of the window, the blinking of the cursor by its mode 12, or how emoji are joined (mode 2027). The terminal does what it does by itself.

### The look of a window

**`window.look`** (no answer) says how a window looks, for [the programs that ask](#screens-of-terminals): `text`, `background`, `cursor`, `palette` (the 16 colours that programs name, in their order), and `light` (true: dark text on a light ground). A colour is a list of red, green, and blue, from 0 to 255. A window says it first on each connection, and again when its theme changes, but not for one that the person only looks at in a list. An older server skips it, and `kea attach` never says it. Neovim in an editor pane gets `light` as its `background`.

### The picker

The search behind one window to pick anything ([decision 11](decisions/11-the-picker.md)). It runs on the machine of the project, and a client gets only the rows that it shows.

1. **`pick.open`** begins one. `source` is `files` (names of files) or `text` (lines in these files), and `project` its ID. Or it is one of [the other sources](#the-other-sources). Or it is `{"question": 7}`: the rows of [a question](#questions), without a `project`. A client has one picker: another `pick.open` takes its place, also one that is refused. The files are listed anew each time.
2. **`pick.query`** (no answer) says what the field has, on each letter and each scroll: `number`, `text`, `first` (a row, from 0), and `rows` (how many, at most 200). `number` is another one each time, and goes on over all pickers of the connection. Send the first one, with an empty `text`, right after `pick.open`.
3. **`pick.rows`** comes from the server, with the fields below. Its rows take the place of all before. While `state` is `runs`, more events can come. **Skip one whose `number` is not the last that you sent.** The server never sends an older one after a newer one, and joins those that the client did not take yet.
4. **Another `text` stops the search before it.** The same `text` with another `first` or `rows` only moves in what was found.
5. **`pick.close`** (no answer) ends it, and so does a lost connection.

| Field of `pick.rows` | What |
| --- | --- |
| `number` | That of the query |
| `state` | `runs`; `done`: this is all; `cut`: it stopped at a limit, so there can be more; `failed`: it broke, and only another `pick.open` helps |
| `total` | How many there are, also those that are not in `rows` |
| `rows` | From `first` on. Fewer than wanted at the end, or when they have more than about 64 KiB |
| `says` | A sentence for the person: what is not known, such as that no language server runs for a file. Left out when there is nothing to say |
| `missing` | Folders of the project that are not there, or that nobody may read. Left out when there is none. The others are searched |

| Field of a row | What |
| --- | --- |
| `text` | To show: the name of a file from its folder on, or a line without its indent, at most 300 characters around the first match. With several folders, a name begins with that of its folder. What a terminal would obey, and what turns or hides text, is `�`, so it is safe to draw |
| `marks` | The letters that matched, as pairs: from the first one to before the second, in characters of `text`, from 0 |
| `detail` | Of a line: the name of its file |
| `file` | The whole path, exact, to open it |
| `kind` | Of a diagnostic: `error`, `warning`, `info`, or `hint`. Of a changed file: `new`, `changed`, `deleted`, or `conflict`. Of a symbol: its kind by the names of the protocol of language servers, such as `Function` |
| `within` | Of a symbol of the file: the one of the same list that has it, such as the class of a method |
| `line`, `column` | Of a line: where the first match is, from 1, the column in characters |

- **Files:** words with a space between them must all match, each with one typing error for every four letters. Large and small letters are the same, until the word has a large one. `'word` is exact, `^` and `$` are the start and the end, and `!word` leaves out. The best match is first. Between two that are as good, a file that an editor pane has comes first (the last one that somebody typed in before the others), and then the shorter name. With an empty `text`, that is the whole order.
- **Text:** the text as it is, on one line. Small letters find large ones too, until the text has a large one. The lines come in the order of the files above, and a line counts once. Rows never move while it runs. Lines come only when the list of files is done. A binary file is left out from its first zero byte on, and a file with a line longer than 1 MiB from there on.
- **Hidden and ignored files stay out** (`.ignore`, and in a Git repository also `.gitignore` and Git's own lists), until `all` is true. `.git` always stays out. A link is not followed and is no row, so a circle does no harm.
- **Limits:** 10 seconds for the list and for each search, 500,000 files, about 5,000 lines (the first ones, not the fastest), 256 bytes of `text` (the rest is cut off), and 32 pickers in one server, also those of commands: one more is refused with `no_room`. A project without a folder is refused with `folder`.

**`pick.files` and `pick.text`** are the same search as one command, with the same rows in the same order. They wait until it is done. They take one of `project`, `folder`, and `pane`; the command line gives its own pane when none is there. When no folder is there, they are refused with `folder`.

#### The other sources

They have all their rows at once, and the letters are matched as for a file. Neovim's rows come from the editors of that project, and Kea starts none.

| `source` | Rows |
| --- | --- |
| `diagnostics` | The errors and warnings, the worst first. What is known comes at once, and the state stays `runs` until no server can say more, at most 10 seconds |
| `changed` | The files that differ from the last commit of Git, by their names. A `deleted` one has no `file` |
| `{"changed_at": 5}` | The same where pane 5 works. In another repository than the folders of the project, such as the worktree of a helper, only its files. That is also so when it is inside of such a folder |
| `symbols` | Names in the whole project by the language servers. Each other `text` asks them again, and takes the question before it back. Without a `text`, there are none |
| `outline` | The symbols of the file that the person sees, in its order |
| `{"list": 5}` | The quickfix list of the editor in pane 5, or its location list when that was opened last. Each row has its number as `row`, and the one where Neovim is has `recommended`. `pane.edit` with this `row` moves Neovim's place in the list too, so `:cnext` goes on from there. It does not when the list is another one by then |

- **`editor.list`** (an event with `stream`) comes when Neovim opens the window of such a list, by `:copen`, a plugin, or `grr`. The window of the list closes at once, and the client opens a picker with `{"list": …}`. One result of a language server opens at once, without a picker.
- **The commands are `pick.diagnostics`, `pick.changed`, `pick.symbols`, `pick.outline`, and `pick.list`,** with `says` in the result, and as a notice. They wait until the rows are all there.
- **Limits:** 20,000 rows of a list, 5,000 diagnostics and symbols, 1,000 characters of a text, and 10 seconds for the servers and for Git.
- **Git starts no program that the repository names:** no hook, no file system monitor, no filter, and it fetches nothing. So a file of Git LFS can show as changed when only its time is new.

**`pick.preview`** gives a `file` around a `line`, for the place beside the list: `is` (`lines` or `binary`), `first` (the number of the first line), and `rows`, at most 80 lines of 240 characters. It opens nothing in an editor. When the disk does not answer for 2 seconds, it is refused with `no_answer`.

**`pick.folders`** gives the folders in a `folder`, for a person who looks for one to open as a project. `folder` in the result is its whole path, and `rows` are as above, by their names. `~` at the start of `folder` is the home folder of the server, and so is no `folder` at all, so a client need not know it. With `all`, those with a dot at the front come too. A link to a folder counts as one. `cut` is true when there can be more: it stops at 5,000 folders, at 1 second, and at a link whose disk does not answer for half a second. A folder that is not there, or that the user may not read, is refused with `folder`, and one whose disk does not answer for 2 seconds with `no_answer`. The server waits for a disk on threads apart, at most 64, and 64 more for links, so nothing else waits. When those for links are all taken, links do not show, and `cut` is true.

**`project.open`** goes to the first project that has a `folder`, or makes one. A link and the folder that it leads to are the same one, but a project with the very name that was given comes first. The names stay as given. A disk that does not answer for 1 second counts as another folder. It gives the `project` and its first `tab`. A new project has the name of the folder. When another project has that name, it gets a number: `shop 2`. A new project starts its orchestrator, `claude`, in the pane of its first tab, as `project.new` does, and gives that `pane`, with `agent_failed` and `why` when it did not start. A project that had no tab gets one with an empty pane.

**`pick.colours`** takes the same `file` and `line`, and gives `colours` for the same rows. The Neovim that runs for that folder makes them, and nobody sees it there. Both lists are empty when there are none: no such Neovim runs, it is busy, it has neither a parser nor older colours (`syntax/`) for the language, or the text is too long. So a client shows the preview at once, and does not wait for this.

| Field of `colours` | What |
| --- | --- |
| `highlights` | Each with its `name` in Neovim, such as `Keyword`, and `bold`, `italic`, and `underline` as Neovim has them. The client has its own colours for the names |
| `marks` | Four numbers each, from 0: the row, the first character, the one after the last, and the place in `highlights`. A later mark is on top of those before it |

### Questions

A program puts rows into the picker of the window and gets the choice: `git branch | kea pick show --title "Which one?"`. [Decision 11](decisions/11-the-picker.md#rows-from-any-program) says why it is so.

- **`pick.show`** asks for a program in a `pane`, and waits. `rows` is a text with one row on each line. When it begins with `{`, each line is JSON with the fields of a row below. A wrong line is refused by its number, and then nothing is asked. At most 100,000 rows in one message, and 32 questions at once.
- **The answer** has `answer` (`row`, `words`, or `no`), `row` (its number, from 1), and `value`: that of the row, or the words.
- **`pick.wait`** gives the answer to a question, also when it is there already. The server keeps the last 32 answers.
- **`pick.question`** gives `title`, `own_words`, `previews` (some row has something to show), `recommended`, `total`, and some rows. **`pick.answer`** takes `question` and one of `row`, `words`, and `no`. A window uses both. **`pick.cancel`** takes a question back.
- **A question ends** with its answer, with its pane, and with the server. With `typed`, it also ends with its command.
- **A pane whose question waits** has the status `blocked` with the kind `question`. When its program says itself that it is `blocked`, such as for a permission, that stays.
- **`typed`** in `pick.show` is the process of a command that a person typed. The question is `typed` only when that process is in the session of the pane's own program.
- For the place beside the list, `pick.preview` gives the file of a row, and `pick.question` with `first` the text that came with it.

| Field of a row | What |
|---|---|
| `text` | To show, and what the letters are looked for in |
| `value` | What the program gets, or else `text` |
| `detail` | Quiet, at the right |
| `recommended` | It is chosen at the start |
| `file`, `line` | Shown beside the list. In `pick.show`, a relative file starts at `base` |
| `preview` | A text in the place of a file |

In `pick.rows`, such a row has its number as `row`, and neither `value` nor `preview`.

### Messages between agents

- **`message.send`** gives `text` (16 KiB at most) to the agent in `pane`. It waits 3 seconds at most for the agent to take it, and gives the number of the `message` and its `state`: `waiting`, `taken`, or `not_delivered`, when the program of the pane ended. When the server stops meanwhile, it is `waiting`, and the next server has it. With `answer`, it answers a message that came from that pane to the own one.
- **From another machine**, the message has `there` (the caller above) in the place of `from`. The first line has the number of the pane and never its name, which stands in the quoted part. Its line for the answer is `send --on <name> <pane> --answer <id>`: the name of a machine of the settings that was met as that Kea, else its host name. With `answer`, the far server takes the number as it is, because it is one of the other machine: the answering client first asks its own server (`pane.own` with `answer`) who sent that message, and sends nothing when the target is another Kea or pane. The same `text` and `answer` from the same far pane to the same pane within 10 minutes is the first message, unless that one was not delivered: the `state` is `already_sent`, and a notice says so.
- **`message.list`** gives those that wait, and the last 100 others, each with the start of its text. With `message`, only that one, whole. One that waits can have a `delay`: why it does not arrive when the agent rests.
- **`message.next`** is for the link in an agent, and only at its prompt. It waits a minute at most, or `timeout`, and gives the oldest `message` that waits and the `text` to put in. Lines of Kea about tasks that follow each other come together, with the number of the last one, and so do those about who is the orchestrator (`about_role`). The second ones begin with "from Kea itself", and name the agent that did it, or else the pane, when the server found one. It changes nothing. **`message.taken`** says that it is in the conversation, with those that came with it. When the link ends between the two, the message comes again with the same number. Both are only for the link: the process that asked first, for as long as it lives. Any other program in the pane, such as a tool of the agent, is refused with `no_link`.
- **`message.hold`** (`pane`, `why`: 1 to 100 characters) lets all messages for the agent in this pane wait, until `message.release`, or for 10 minutes: `until` says when, in seconds since 1970. It is in `work.json`, so a new server knows it, and it goes with the program of the pane. The same `why` again starts the 10 minutes again, and another one is refused with `in_use`. Who sends a message meanwhile, asks a question, or ends a task gets a notice with the `why`. What `message.next` gave before the hold still arrives.
- **`message.stopped`** is for the link: the person ended a turn with Esc, and Claude Code refuses each prompt of a plugin until they send something. The next `message.next` takes it back. Until then, who sends a message gets a notice, and `agent.open` is refused.
- **`agent.open`** (`pane`, `conversation`) opens another conversation in an agent that runs, and gives the ID of the one from `before`. Only a link that says its own `conversation` with `message.next` can do it: it gets `open` with the ID, in the place of a message, and answers with `agent.opened` (`conversation`, and `why` when it did not open). When the pane has it already, nothing happens, and `before` is the same ID. Refused: `no_link`; `in_use`, when the agent in another pane has it; `invalid_params`, when the agent does not find it. `running` says that nothing changed and that it can work later: the agent works, asks something, was stopped, or did not fetch it within 5 seconds. `no_answer` says that nobody knows, and `pane.again` tells. When the command ends before the link answered, the conversation stays taken until the link answers, asks for the next message, or ends. Nothing of it is saved: a server that ends forgets it.
- **`project.remote-control`** (`project`, `to`: `on` or `off`) says whether the person can follow the orchestrator from another device. The project has it as `remote_control`, left out when nobody said it, and an older Kea drops it when it saves. The result has what the project `wants`, the `pane` of the orchestrator, how it is `now`, the `age` of that in seconds, and `why` it is not known or not so. The link says how it is with `remote_control` of each `message.next`: `on`; `asked`, when a `/remote-control` is open there; `unknown`, when it is not connected but can connect again by itself; and `off` only when none of these is so. It gets `remote_control` and the `name` of the project there, in the place of a message. Then it says how it is again, with `why` when it could not. It gets this once in each conversation, and again after each command. When the agent began to work meanwhile, the link does not switch it, says how it is without `why`, and gets it again later. With `to`, the command succeeds only when the link said that it is so, and for `off` also the link of each other Claude in the panes of the project. A Claude without a link is not off, and a pane where no Claude runs is. Else the project keeps it, and it is refused: `no_link`, for `on`; `running`, when the agent works, was stopped, or did not fetch it within 5 seconds, and then it happens later; `no_answer`, with the `why` of the link, or with the other panes that are not off.
- **The server finds the pane of the caller itself:** from the process at the other end of the socket up through its parents, to the program of a pane. A process that is younger than its child or its connection got a number that was given away again, and ends the search. Without a pane, such as for a person over `--on` and in `tmux`, the message is from "the person, or a program in no pane", and its first line says that it approves nothing. When that program, or one above it, is one that the server started for a line in `run` of a plugin, the message has `plugin` with its name, and the first line says that.
- **The first line of `text` is the server's.** Each line of the sender begins with `> `, and characters that end a line or hide are replaced.
- **`no_link`:** no agent there ever asked with `message.next`, or it ended. A link asks once at its start with a `timeout` of 0, also when its agent works. Kea types nothing in its place.
- 32 can wait for one pane, and 60 can go from one pane to another within an hour, also from a pane of another machine. So two agents that only answer each other stop.
- **When an agent ends and its shell stays,** its messages wait, and the next agent in this shell gets them.
- They are in `work.json`, beside `state.json`, and on the disk before the command answers. A server that cannot use this file calls it `work.json.broken-` with the time in seconds, says so in its log, and starts without the messages and the tasks.

### Conversations

- **`conversation.show`** reads what a person and an agent said and did from the agent's own file, into one form that is the same for each agent. When the agent has no such file any more, it is [what Kea saved](#saved-conversations). Only the files of Claude Code can be read now.
- **It takes one of these:** `pane`, whose agent said its conversation with OSC 7577, also when it has ended; `id`, the agent's own ID, which is looked for in `~/.claude/projects`; or `file`. With `project`, an `id` is only looked for in what Kea saved in that project. A pane where no agent said one is refused with `no_link`.
- **The answer is a part of it:** `text`, at most 1 MiB, which can end in the middle of a line, and `next`. Ask again with `after` set to that, until there is no `next`. What the agent writes meanwhile is not in it. `next` names the conversation: when the pane has another one by then, the answer is `invalid_params`, and you begin again. The server never has the whole file in memory. Four can read at the same time, and the others wait.
- **From another machine**, it needs the level `read`, as the screen of a pane does, and with less than `control` only a `pane` can be named. A window that knows this machine only from the account gets none of a local project. It cannot name a `file`, and an `id` only with its `project`.
- **It can have secrets:** all that the agent read. No error has a text of it.

**The form** is lines of JSON. The first one is the head:

```json
{"form":1,"agent":"claude","id":"4b27","parent":null,"folder":"/srv/shop"}
```

`form` is the version. It grows only when an old reader would understand something wrong. A form that is newer than the reader: say so, and ask for an update. Then comes a line for each thing that happened, in order. `is` says what it is. `id` is the agent's own, so it stays when the file is read again. `at` is the time, as RFC 3339 in UTC:

```json
{"id":"a1","at":"2026-12-29T10:02:11Z","is":"person","text":"The total is wrong","pictures":["8f434346648f6b96.png"]}
{"id":"a2","at":"2026-12-29T10:02:15Z","is":"answer","model":"claude-opus-5-6","text":"I look at cart.rs."}
{"id":"a3","at":"2026-12-29T10:02:16Z","is":"tool","name":"Bash","input":{"command":"bun test"},"end":"failed","output":"2 fail"}
{"is":"skipped","kind":"attachment edited_text_file","count":3}
```

| `is` | What |
| --- | --- |
| `person` | The person wrote `text`, also a command for the agent itself, such as `/model opus`. **It can also be what an agent typed** with `pane.send`, or the first prompt of a helper: the file of the agent does not tell them apart |
| `note` | The agent got `text` as a message, and the person did not write it. `from` says who: a plugin by its name, `agent`, `background`, `command`, or the agent itself. **It never speaks for the person** |
| `answer` | `text` of the `model` |
| `tool` | `name`, `input` (a text when it is nested too deep for JSON readers), and how it ended in `end`: `open` (not yet, or nobody saw it), `done`, or `failed`. The last two have the whole `output`. `cut` is true when the agent itself has no more of it. `changed`: the files that it changed, as far as the agent saw it. A helper inside the agent is a tool too, with its report as the output |
| `question` | The agent asked the person. `asked` has a `text`, `choices` (`label`, `about`), the `answer`, and a `note` for each. Without `answer`: there is none yet |
| `summary` | A compaction: the agent goes on with `text` in the place of all before it. What was before is there too |
| `gap` | Something is missing here: the file is damaged, or Kea cannot read this line |
| `skipped` | At the end: `count` things of a `kind` are in the file, and not here |

- **Skip a kind and a field that you do not know.** New ones can come without a new version. A new value of `end` needs one, because an old reader cannot read such a line.
- **A line can change:** a tool goes from `open` to `done` or `failed` under the same `id`, and a question gets its answer. So take the whole form again, and not only what is new at its end.
- **A picture has a name made of its content**, so the same one has the same name everywhere. The picture itself is not in the form, and no command gives it yet. It is with the saved conversation.
- **Only the branch that counts:** what a `/rewind` left behind is not there.
- **Left out without a word:** thinking, costs, permissions, and the bookkeeping of the agent. All else that the reader does not know is counted.
- **A file whose lines have a form that Kea does not know is refused**, with the number of the line. Half of a conversation would look like all of it.

**The end of a turn** is the event `agent.turn`, for each client that subscribed. An older client skips it:

```json
{"pane":3,"agent":"claude","conversation":"4b27","file":"/home/me/.claude/projects/-srv-shop/4b27.jsonl","ended":"done"}
```

- **`ended`** is `done` (the agent answered), `stopped` (the person stopped it), `failed` (an error, or the model refused), or `left`: no turn, the agent goes to another conversation or ends. The helpers inside an agent have no event.
- **The link in the agent says it** with the command `agent.turn` (`ended`, `conversation`, `file`), and waits for nothing. The server takes it only from the agent itself: the program of a pane, or one that a shell there started, named `claude`, `codex`, or `pi`. A command that a tool of the agent runs is refused with `no_link`, and so is each caller of another machine. This is a guard against mistakes, and no proof: a tool that becomes `kea` with `exec` looks the same as the link. So the event only says when to look at the file, and never that its text is true. `file` must be a file of this agent with this ID, as `conversation.show` finds it. Only Claude Code says it now.
- **The event comes when nobody wrote to the file for 300 ms,** after 3 seconds at most: Claude Code writes the last answer some 80 ms after its turn ended.
- **It is a moment, and is not kept.** A client that was not there, or was too slow, does not hear it later. It has the same rules as the state: the level `read`, and nothing of a project that a window of the account does not see.
- `kea events` prints a line for it, and with `--json` an object with only `turn`. Skip such a line when you follow the state.

What a Claude Code says, tried with 2.1.356:

| What happens | Event |
| --- | --- |
| A turn ends with an answer | `done` |
| Esc, or Ctrl+C, in a turn | `stopped` |
| The API gives an error | `failed` |
| Work in the background wakes the agent, also a helper that ends | `done` for the turn that it began. The end of the helper itself: nothing |
| `/clear`, `/resume`, `kea agent open` | `left`, with the conversation before |
| `/exit`, or Ctrl+C twice | `left`. The pane can have ended before the event |
| `/compact` | **Nothing**, but the file is another one after it |
| Claude Code is killed | **Nothing** |
| No server runs, or it starts again | **Nothing**, also not later |
| `claude -p`, a Claude Code without the plugin of `kea guide claude`, one in `tmux`, or one with its files in another folder (`CLAUDE_CONFIG_DIR`) | **Nothing** (from the code, not tried) |

So whoever needs the whole conversation also looks at the file itself: when a server starts, when a pane ends, and before the conversation goes to another computer.

### Saved conversations

Claude Code deletes its files after 30 days. So the server saves each conversation in the folder of the profile, and it stays until its project is [removed](decisions/22-archive-and-remove.md): **Kea deletes none by itself.** The file of the agent is not Kea's, and stays also then.

- **It saves after each turn,** and at the moments when an agent says nothing: when an agent begins a conversation, leaves it, or is killed (2 to 4 seconds later), and when a server starts. A compaction is saved with the next of these. A conversation from before that no pane has is not saved: Kea does not search the old files of agents. The agent waits for nothing: one thread of the server does it, one conversation after the other.
- **It belongs to the project of its pane.** The same conversation that goes on in a pane of another project is saved there too, as a whole. A project that left this computer and came back has its conversations again, also with another number. One that was removed and made again with the same name is another project, and has none of them.
- **A project that somebody takes out of the account and keeps** is a local one from then on. What was saved in it before stays with it, and does not show in the one of the account.
- **`conversation.list`** (`project`, or `from`, a pane of it) has each with `id`, `agent`, `title`, `folder`, `at` (the last save), `bytes` (what the agent wrote), `packed` (what it takes here), and `pane`, when the agent there has it now. `lacks` says what is not here, and why: a file of the agent that Kea could not read, a part that the disk lost, or all of it, when a newer Kea saved it or its list is damaged.
- **`conversation.open`** opens one in a new tab of its project, with `claude --resume`. When the agent has no file any more, Kea puts it back, with the files beside it, and never over one that is there. While an agent has the conversation, it is refused.
- **A window that knows this machine only from the account** gets those of the projects that are in the account, by their `project`.
- **When it cannot save,** such as on a full disk, the person gets a notification. What was saved is safe, and Kea tries it again after the next turn, and every 5 minutes.
- **When the disk loses a part,** the next save or the next start of the server sees it by its size, and writes it again from the file of the agent. When the agent has no file any more, the person hears it once.

**The files** are for years, and other computers will get the same ones. All are only for this user:

```text
conversations/<number of the project>/
├─ project.json             whose they are
└─ <agent>-<ID>/
   ├─ conversation.json     which parts make which file
   └─ parts/000001.gz …     each written once, and never changed
```

```json
{"saved":1,"whose":{"account":{"id":"c41f…","made":"9d02…:7"}},"name":"shop"}
```

```json
{"saved":1,"agent":"claude","id":"4b27","file":"agent/-srv-shop/4b27.jsonl",
 "folder":"/srv/shop","title":"Cart total","at":1798525316,"next":4,
 "files":{"agent/-srv-shop/4b27.jsonl":{"modified":[1798525316,0],"parts":[{"part":1,"until":190412,"size":54120,"sha256":"…","file_sha256":"…"}]},
          "form.jsonl":{"parts":[{"part":2,"until":20417,"size":6210,"sha256":"…","file_sha256":"…"}]},
          "pictures/8f434346648f6b96.png":{"parts":[{"part":3,"until":812,"size":835,"sha256":"…","file_sha256":"…"}]}},
 "form":{"end":"{\"is\":\"skipped\",\"kind\":\"attachment new\",\"count\":3}\n"}}
```

- **`whose`** is one of three. `local`: of a project that is only on this computer, with its `machine` and its number (`project`). `account`: of one in the account, with its `id` there and where it was `made`, as `<machine>:<number>`. `guest`: only from an older Kea, of one on another computer that started something here, with `machine` and `project` there, and `account`, its ID there, unless it is local.
- **A folder belongs to the project with its number,** also when that becomes local or goes to the account. When no project in Kea has this number, it belongs to the one that it was before: one of the account finds it by the ID or by where it was made, and a local one only by all that `local` or `guest` has. **What was said in a local project never shows in one of the account,** also not in a copy of it from before. A new project never gets the number of a folder that is there.
- **A file is its parts one after the other,** unpacked with gzip: `gunzip -c parts/000001.gz parts/000005.gz`. A part has 16 MiB at most before it is packed. `until` is where it ends in the file. `size` and `sha256` are of the packed part, as `sha256sum` says it, so each can be checked alone. `file_sha256` is of the file from its beginning until there, so it also proves all before it. `lost`: the disk does not have this part any more.
- **`agent/`** has the files of the agent as it wrote them, with their places below its folder (`~/.claude/projects`): the conversation (`file` says which one), its helpers, and its long outputs. Of a file with lines, only the whole lines count. **Not there:** `~/.claude/file-history`, with which Claude Code takes changes of files back.
- **`form.jsonl`** is [the common form](#conversations), and `form.end` has its last lines, because they change with each turn. `form.missing`: why this Kea could not read the file of the agent. The file itself is saved all the same.
- **`without`** has the files of the agent that Kea could not read at the last save, and why.
- **A folder `<agent>-<ID>+2`** is for a second conversation with the same ID, such as the late turns of a computer without a connection. Nothing makes one yet. This Kea shows it in the list, and leaves it as it is.
- **`before`** has the parts of a file of the agent whose beginning changed later. Nothing else has that text.
- **The list is swapped last,** when all of its new parts are on the disk. So a server that is killed, or a power cut, leaves the save before or the new one, and never a half. A part that the list does not name is of a save that did not finish, or of an older form: nobody reads it.
- **A list with a higher `saved`** is from a newer Kea. An older one does not touch it, and says so.
- **Each turn gets parts of its own, and nobody packs them together later.** In 1,262 real conversations, that took 1% more than whole files, also for one with 2,515 turns. The list of such a one has 1 MB, and is written whole.

### Tasks

[Tasks](tasks.md) says what they are. `task.create`, `task.claim`, `task.assign`, `task.needs`, `task.wait`, `task.block`, `task.unblock`, `task.complete`, `task.release`, and `task.cancel` change one, and `pane.split` with `task` gives one to the new pane before its program starts. `task.list` and `task.read` read them, and only `task.read` gives the long texts: `about` of the task and of `on`, `report`, 16 KiB at most each, and `done_when`, 1000 bytes at most. The server finds the pane of the caller as for messages. At most 300 are open. They are in `work.json` too, and have their numbers from the same count.

- **Old and new names.** The command line has the words of Vercel's Board. The states and fields keep the names that they had, so that an older client and an older server can read them. The old commands go on to work: `commands.list` has them with `is_old`, and no help shows them. The same holds for an argument with `is_old`.
- **`task.wait`** takes `title`, or one of `until` (with `folder` and `limit`), `at`, and `in`. In `task.read` and `task.list`, `on` then has `watch`: `until` is `time` with `at`, or `command` with `run`, `folder`, `limit` in seconds, `told` (the agent heard that it still waits), and `next`, when it runs again. Without `next`, it runs now. The state and its events have no `watch`.
- **`output`** in `task.read` is the end of what the command printed.
- **`told`** in `task.read` and `task.list` is what the server said of a silent agent in this state of the task: `{"agent": {"at": …}}` (it was asked), `rests`, or `ended`. The state has it not.
- **A message about a task** has `task` and no `from`: it is from Kea. A notification about a task is from `kea` without a pane, with the key `task/` and the number.

| Old command | New |
| --- | --- |
| `task.new` with `title` and `about` | `task.create` with `text`: the first line is the title |
| `task.show` | `task.read` |
| `task.take`, `task.give`, `task.free` | `task.claim`, `task.assign`, `task.release` |
| `task.done` with `report` | `task.complete` with `result` |
| `task.wait` with `for` | `task.block` for an answer, `task.needs` for a task, else `task.wait` with `title` |

| In the protocol | In words |
| --- | --- |
| `next` | ready |
| `working` | claimed |
| `waits` | waiting, or blocked: with `question`, or for `person` |
| `done`, `report` | completed, the result |

#### The thread of a task

- **`task.reply`** takes a `number`: of a task for a note, or of a question for its answer. With `wake`, a note wakes too. **`task.ask`** and **`task.block`** ask, and the second one lets the task wait for the answer. Each gives the number of its `entry`, from the count of tasks and messages.
- **`task.read`** also gives `thread`, the oldest first, and `gone`, optional: so many fell out. An entry has `number`, `from` or `from_there` or neither (the person, or a program in no pane) as a task has it, `who`, optional (who was in the pane of `from` then, as `gave` of a task), `since`, `kind` (`note`, `question`, or `answer` with `to`, the number of the question), and `text`. A question is open when no answer to it is there. With `after`, the thread has only what came to this server after that entry. That is not always the end of it: another computer can have written before.
- **To see a new one**, look at `entries` of the task in the state: it only grows.
- **`last`** in `task.list`, optional, is one line of 120 characters at most: the first line of the report, or else of the newest entry. The state has it not.
- **A message of an entry** has `task` and `entry`: its `number`, its `kind`, and `for_you`. Its `from` is who wrote it, so it is no line of Kea. The first line is the server's, as for each message.
- **A number from the account** that is more than a million ahead of the count here is not taken: the task or entry gets one of this computer.
- **In the account**, an entry is a row of its own: `{"t":"entry","id":…,"task":…,"body":…}` goes to the Worker, and comes back to each computer with its `seq`. The same `id` counts once. `hello` has `entries`, the last `seq` that this computer has. A Worker before version 4 knows none of this, and the computer sends it nothing. A computer that asks gets the newest 100 of a task, and of the older ones only questions and answers. An entry that fell out of a full thread before it went to the account never goes there. What a server cannot read, such as a kind from a newer Kea, it asks for again at each connection, with all that came after it.
- **A question that blocks a task** is in the task of the account too, with its `id` there and its `number`. So the task keeps its question when the number is taken on another computer, or when the entry comes later. When it never comes, the giver gets a line that the task is blocked, and `task.unblock` lets it go on.

### Notifications

Something for the person that needs no answer, from anybody: one list on the server, which stays over a restart.

- **`notify.send`** (short: `notify`) takes `title`, and optional `text`, `level` (`info`, `warning`, `error`), `key`, and `action`: at most three, each with a `label` and a `command`, the words after `kea`. It gives the number.
- **`details`** in `notify.send` is long, raw output, 16 KiB at most. A notification then has `has_details`, and **`notify.show`** gives them: they are not in the state or in an event.
- **The server finds the sender itself**, as for [messages](#messages-between-agents). `from` has `who`: `kea`, `pane`, `plugin`, or `unknown`. One from `kea` has the `pane` or the `task` that it is about. A client always shows it.
- **`state`** is `new`, `seen`, `done` (with `action`, from 1), or `dismissed`. The next one with the same `key` from the same sender takes the place of the old one: it keeps the number and is `new` again. With the same words, `times` goes up.
- **An action is a command of the server, and only the person starts it.** No shell reads it. One of a plugin is a command of that plugin, or a `kea` line of its `run`, and never `notify`.
- **`notify.dismiss`** takes one back, and **`notify.mark`** is for a window: it says that the person saw some, or did an action.
- **`notify.list`** has the last 20, or as many as `last` says, and all [questions](#questions) that wait, with `question` in place of `id`.
- **The editors are in it too:** each error and warning, and what offers the person something. `from` is `kea` with the pane, and `key` is the program and the number of the note in `kea_notes`, such as `7/1766762400001`. An offer has one key for each kind instead, such as `7/show/5` for buffer 5, `7/colours/5`, and `7/restart`, so the same offer again takes the place of the old one. When an offer has no sense any more, or its Neovim ends, the entry stays without `actions`.
- Characters that hide are replaced. A title has at most 100 characters and a text 1000, and a longer one is cut with `…`. The list has at most 100, and 20 of one sender. Of those, the oldest that is over goes first, and one with an action goes last.
- They are in `notifications.json`, beside `state.json`. A change counts before it is on the disk. When the disk does not take it within 2 seconds, the command says so, and has done it.

### Plugins

[Plugins](plugins.md) says how to use them. A command of a plugin is in `commands.list` like the others, as `<plugin>.<command>`.

- **`plugin.list`** gives for each its `name`, `about`, `folder`, and `state`: `starting`, `running`, `faulty` (its commands work, and what it does by itself had an error), `last_good` (the newest version does not start, and the one before goes on), or `broken`. The last three have `why`, and so has `starting` while the server downloads the Node that plugins need. `may` is what it can do outside its folder, in words for a person, and `off` has the names of the projects where it is off. `footer`, left out when there is nothing, is the list of what it says at the bottom of the window, as in [the state](#the-state).
- **`plugin.add`** and **`plugin.load`** give it what its `plugin.json` asks for, and answer with `may`.
- **`plugin.off`** and **`plugin.on`** take a `name` and a `project`. The server knows the project of a caller by its process, as for messages. A call from no pane is never refused.
- **`plugin.help`** gives the `text` that a plugin has about itself.
- They are in `plugins.json`, beside `state.json`, and what each keeps is in `plugin-state/<name>.json`. `plugin.remove` deletes that. What a plugin keeps with `memory` is only in the server. `plugin.view` gives it with `memory: true`, which a window asks of the server of its own computer, and it goes only to a client that said `here`. The one other case is the page of an `account`: a window (role `app`) on another computer that names one gets the memory of this account, with the level `control`. `pane.capture` goes by the same rule, and with `state` its picture has no memory at all.
- **`accounts` of a view has the names between which a person switches on its page,** the active one first. With one of them, `plugin.view`, `plugin.picture`, `plugin.answer`, `plugin.press`, `plugin.shows`, and `plugin.fresh` take `plugin` and `account`, and the server puts that name into the argument `account` of the command that runs. A connection of the account may ask these too, although they name no project, and hears of the views with a page and `accounts`, and of no others. Below the level `control`, `accounts` is empty.

### Events

After `events.subscribe`, the server sends the notification `events.changed` once at once, and then after each change:

| Field | What |
| --- | --- |
| `run`, `revision` | The state that the client has after this event |
| `projects` | The ID of every project, in order |
| `order` | The keys of projects in the order of the sidebar, always all of them, as in the state. Left out when there is none. |
| `bottom` | The keys of the projects at the bottom of the sidebar, always all of them, as in the state. Left out when there is none. |
| `folded` | The keys of the folded projects, always all of them, as in the state. Left out when there is none. |
| `changed` | Each project that is new or different, whole |
| `workers` | Every worker, whole. Left out when there is none. |
| `statuses` | The [status](#the-status-of-a-program) of every pane that has one. Left out when there is none. |
| `seen` | [The editor that agents see](#what-agents-see-of-an-editor), as in the state. Left out when there is none. |
| `questions` | [The questions](#questions) that wait, as in the state. Left out when there is none. |
| `notifications` | [The notifications](#notifications), all of them. Left out when they are as before. |
| `tasks` | [The tasks](#tasks), all of them, as in the state, also when there is none. Left out when they are as before, because they are many and change seldom. |
| `footer` | What plugins say in the header of the pane that has the keys, all of it, as in the state. Left out when there is nothing. |
| `computers` | The other computers of the account, all of them, as in the state. Left out when there is none. |

**What a client does with it:** put the projects of `changed` in the place of its old ones, forget each project that is not in `projects`, take `order`, `bottom`, `folded`, `workers`, `statuses`, `seen`, `questions`, `footer`, and `computers` as they are, and `tasks` and `notifications` when they are there, and keep `run` and `revision`.

- **To come back**, a client gives the last `run` and `revision` in `after`. It gets what is different since then, however long ago that was. Without `after`, or after a new start of the server, `changed` has every project, and `tasks` is there.
- **`run`** is random for each start of the server. A revision has a meaning only within one run: a crash can lose the last ones, and their numbers then come again for something else.
- **An event says what is, not each step.** Several changes can come as one, when the client was slow. Nothing waits for it, and nothing piles up.
- `kea-client` has this rule as `StateCopy`, and `kea events` prints the events. While nobody takes them, the client keeps one event, and joins each new one into it.
- An event can come before the change is on disk. Only the answer to `commands.call` says that it is.
- A second `events.subscribe` takes the place of the first.
- **`events.subscribe_account`** is for a window that knows this computer only from the account of the person. It has the projects of the account, and the work that runs here for a project of the computer that asks, also of a local one. Which computer that is, the server knows from the connection that it lent, and not from what the other one says. Of every other local project it says nothing: not that there is one, and nothing of its panes, tasks, notifications, or workers. What has no project counts as local.
- **From then on, the whole connection is of the account.** It gets nothing of such a local project from any request, and one rule (`hears.rs`) says so for all of them:
  - *Refused as not there:* each project, tab, pane, task, question, and notification that a request names, and that this computer does not hear of.
  - *Refused:* `state.get`, `events.subscribe`, `connection.list`, `connection.connect`, a file of such a project in `pick.preview`, `pick.colours`, `pane.edit`, `editor.diagnostics`, `link.open`, and `link.piece`, `project.open` of its folder, `project.new` with `local`, and each command that names nothing of a project, such as `notify.list` or `agent.list`. So a new command tells nothing until somebody lets it.
  - *Refused with `no_answer`:* a file that such a command names, when the disk does not say in a second whose it is.
  - *Left out:* the tasks of such a project in `task.list`, its files in every list and search of a project around it, the name of a local project of a third computer in `from_there`, and who was in a pane of such a project. What goes to the account does not have that name either.
  - *Of the page of an account:* each object with a `pane` of such a project is left out of the `memory` of `plugin.view`, and of what a command of the plugin answers. A command with such a `pane` is refused as not there.
  - *Whose file it is:* of the project with the nearest folder above it. When two projects have that same folder, one that is not hidden is enough.
  - *Ended:* what is open of a project that becomes local. A stream gets its `over` with `no_such_pane`, a picker says `failed`, and files on their way do not arrive.
  - *Open:* `pick.folders`, which gives the names of folders on the disk, `project.new`, and the list of the commands.
  - When the level goes below `read`, the server ends the connection, so that no old row stands there as if it were of now.
- **It is no lock.** It only keeps such a window from showing what has no place there. Over another connection, with the level `read` or `control`, a computer can still ask for all: with `events.subscribe` or `state.get`, or with a command and `--on`, which has the level and not this rule. The level `message` in `[allow]` is the lock for the content: no state, no screens, no files, and no tasks. It hides the names of the local projects too: see [who calls](#who-calls).
- **Do not put something into the project only to get it sent.** What changes often stays beside it, as `statuses` do, and is not saved. What is a moment (a bell) gets an event of its own. A client skips an event that it does not know.

### Reasons on this link

These come next to the first four of the [list](#reasons), `version`, `no_terminal`, and `system`.

| `code` | `reason` | Why |
| --- | --- | --- |
| 100 | `unknown_command` | No command has this name |
| 101 | `no_such_project` | About the ID or the name |
| 102 | `no_such_pane` | About the ID |
| 103 | `name_taken` | Another project has this name, or another pane of the project |
| 104 | `not_empty` | The project still has panes, in tabs or hidden, or its worker has programs that no pane has. Or a program was to start in a pane that is not empty |
| 105 | `no_room` | A pane is too small to split, a border cannot move, a split would be too deep, a tab would have too many panes, the state would be too large, or there are too many connections |
| 106 | `no_such_tab` | About the ID |
| 107 | `hidden` | The pane is hidden, and the command needs one in a tab |
| 108 | `not_hidden` | The pane is in a tab, and the command needs a hidden one |
| 109 | `no_answer` | A worker did not answer in time. It can still do it, and the state then shows it. |
| 110 | `no_worker` | The worker did not start, went away, or cannot be used |
| 111 | `other_kea` | `KEA_PANE` is from another server, or from one that lost its state |
| 112 | `in_use` | A project has the worker, so it ends with its panes |
| 113 | `no_such_worker` | About the ID |
| 114 | `stopped` | The server was stopped before the command was done |
| 115 | `no_screen` | The server switched the screen of the terminal off |
| 116 | `own_pane` | A pane cannot be shown inside itself |
| 117 | `time_limit` | What the client waited for did not come in the time that it gave |
| 118 | `unsaved` | An editor has text that is not saved, or a program runs in it, and the command would end it |
| 119 | `no_editor` | The pane has no editor, or no editor has the file |
| 120 | `restarting` | The Neovim of this pane restarts. Ask for the pane again |
| 121 | `setup` | The editor restarted and shows its files, and its setup has an error. The text has it, with its file and line |
| 122 | `no_window` | No window of Kea is open, so nobody would see the question |
| 123 | `no_such_question` | It was answered or taken back, or its pane or the server ended |
| 124 | `no_link` | No agent runs in the pane that Kea can hand a message to |
| 125 | `plugin` | There is no such plugin, or it does not run, or its command failed. The text says which, with the file and line |
| 126 | `not_your_task` | Another pane gave the task, and another one does it |
| 127 | `task_state` | The task is in a state that has no such way |
| 128 | `not_allowed` | The settings of this machine do not allow that to the machine of the caller |
| 129 | `archived` | The project is archived. The text says how to bring it back |

### Choices that can grow

On this link, plugins and newer servers bring new values, and an old client cannot be repaired afterwards. So these choices get new values without a new version, and **every client must survive a value that it does not know**, of any form:

| Choice | What an old client does with a new value |
| --- | --- |
| The type of an argument | It shows the command, and refuses only this argument |
| The type of a result | It shows the value by its shape |
| The `source` of a picker, for an old server | It refuses it with `invalid_params` |
| A `choice` in a description, such as the direction of a split or what closing did | It takes the values from the description. In a result, it shows a text that it does not know. |
| The `content` of a pane | It shows the pane in its place, and says that it does not know what is in it |
| A method, an event, a reason, a kind of frame | As on the other link: refuse, skip, a refusal like any other, skip |
| The `role` of a client, for an old server | It says hello |

**An editor was the first new `content`.** A client from before it shows "This needs a newer Kea" in its place. A server from before it does not start with a saved state that has one, because it would lose the pane. So close every editor pane before you go back to such a Kea.

**The others are closed**, because nobody could draw or read what is around a new value: the `state` and the `screen` of a terminal, the `state` of a worker, the `state` and `kind` of a status, the `state` of a picker, `axis`, the forms of a layout (`pane` and `split`), the `direction` in `was`, and the two forms of a text and of an `id`. A new value there needs a new version.

## What a new version may do

| Change | New version? |
| --- | --- |
| A new field that is safe to skip | no |
| A new method, kind of frame, or reason with a new code, when the sender can do without it | no |
| A field where skipping it does the wrong thing | make it a new method |
| A new value in a [choice that can grow](#choices-that-can-grow), on the link to a client | no |
| A new value in any other choice, such as a signal or a state | yes |
| Removing or renaming something, a new meaning, a new required field | yes, and the old version stays supported |
| Raising `oldest` | only when no such worker can still run |
| Changing or removing what is [frozen](#do-two-versions-fit) | never |

Each new version adds its own files with saved messages. The old ones stay, and their tests too.
