# The protocol

What goes over a connection, for someone who writes one side of it in any language. There are two links, with the same frames and messages: between a server and a worker, and [between a client and a server](#the-link-to-a-client). What is said about a worker counts for the first link. The section on the second one says what differs there.

**Compatibility promise:** it starts when Kea is first used for real work, at the end of milestone B. Until then, version 1 may change freely.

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
- **An error** goes by its `code`, see [Reasons](#reasons). `data` has the same as a name, for a person who reads along. `message` is for a person too, and never repeats a value from the request. `id` is null when the refused frame had no `id` that could be read, or was no message at all.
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
| `watch` | `program`, `from`: a place | `{}` | Sends the output from there, and then all that comes, on this connection |
| `resize` | `program`, `size` | `{}` | Gives the terminal a new size |
| `signal` | `program`, `to`, `signal` | `{}` | See [Ending a program](#ending-a-program) |
| `inspect` | `program` | `foreground` (a process group, or null when there is none), `processes` (each with `pid`, `group`, `name`) | What the program has running, see [Is the shell idle?](#is-the-shell-idle) |
| `forget` | `program` | `{}` | Forgets an ended program and its output |
| `become` | `binary`: a path | none when it works | The worker becomes this binary and keeps its programs. See below. |

- `program`: the ID of the program. In `start`, the ID that the new one gets.
- `command`: a path, or a name to find on the `PATH` in `env`. `args`: the rest, without the command.
- `folder`: an absolute path, or the start is refused with `invalid_params`.
- The number of programs has a limit, because the system limits the open files of a process: about 500 with a terminal, or fewer when the hard limit of the system is lower. A start above it is refused with `system`. The worker raises only its own soft limit. A program gets the limits that the worker was started with.
- `env`: pairs of name and value. A name is not empty and has no `=`, or the start is refused with `invalid_params`: the sender leaves such a variable out. See [The environment](#the-environment).
- `resize` after the program ended is refused with `ended`.
- `size`: `cols` and `rows`, at least 1, and `cell_width` and `cell_height` in pixels, 0 when not known.

The worker knows no notifications from the server, and skips each one.

**Input (kind 4)** is bytes for the program to read. `answers` is a place: these bytes answer the questions that the program asked before it. 0 means that they answer nothing, because a person typed them. The worker writes the bytes and remembers `answers` in one step, so that a later server never answers twice. It takes a frame whole, or drops it whole and says `input_dropped`, also when `answers` is after the end of the output (`no_such_place`): one such place would silence every later answer. When the program ends while input still waits for it, one `input_dropped` has the bytes of all that waited. Input for a program that closed its terminal waits there, until a process opens it again. Input has no number and no other answer, because each key is one.

**State (kind 5)** is a picture of the whole terminal at a place, written as plain terminal output. The worker keeps it, drops the output before that place, and never reads it. It ignores one that is older than what it has, for a place that its output does not have, or for a program that is unknown or plain. There is no answer. A state has no time, because the server never answers a question in it.

**`become`:** the new binary first rehearses. When it takes over, the connection ends, and the next hello comes from it. When it does not, the answer is an error: `rehearsal` when nothing changed, or `way_back` when the old worker went on as a copy. The copy is another process, so it closes the connection after this answer, and its next hello has the new `pid`.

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
| 6 | `no_terminal` | `resize`, input, or the signal target `foreground`, for a plain program |
| 7 | `no_such_place` | `watch` from a place after the end of the output, or input that `answers` one |
| 8 | `folder` | The folder cannot be entered |
| 9 | `command` | The command cannot be started |
| 10 | `input_full` | The program does not read, and too much waits |
| 11 | `rehearsal` | `become` failed, and nothing changed |
| 12 | `way_back` | `become` failed, and the old worker went on as a copy |
| 13 | `unproven` | After a way back, the worker cannot prove that the process ID is still the one of its program |
| 14 | `system` | The system said no, for another reason |

A code that you do not know is a refusal like any other.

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

After the program ended, `inspect` lists what is left of its session, without the program itself, and `foreground` is null. A process that ended, and that its parent did not collect yet, is never in the list.

**For a plain program**, `inspect` gives the same list, and `foreground` is always null. So the server can see language servers that outlive their Neovim.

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

**After a way back this is not so.** The worker is then not the parent, and the ID is free as soon as the program ends. It then sends a signal or lists processes only when it can prove that the ID is still its program, with a handle that it opened while it was the parent. Else it refuses with `unproven`. (For the pull request that builds it: `pidfd` on Linux, `kqueue` on macOS.)

### Smaller ones

- **The server chooses the ID of a program**, so it can save which pane it is for before the program starts. After a crash at any moment, the list of programs says if the start happened. It takes an ID above all that the worker has and all that it saved, and never one again. An ID above 2^52 in the list of a worker is none that a server gave: the server does not follow it, and shows the entry as unreadable, or one broken worker could use up all numbers.
- **No limit for output that is on its way, for now.** On this link the worker's log is the buffer: it reads the log only as fast as the server takes it, and the server always takes it, because its own terminal state needs every byte. The 64 KB for each stream are for the link to a client. A limit can come here without a break, because each byte has a place: a new notification "I have everything before place N", and a new field in `watch` that turns it on. An old worker skips the field, and works as today.
- **A server that hangs must not stop a program.** A worker closes a connection that takes nothing for 5 seconds while output waits for it. The program then goes on, as when nobody watches.
- **A server that asks and does not read** cannot fill the worker's memory: while more than 32 MiB wait for it, the worker does not read what it says.
- **Many requests at once** do not stop the programs: after about 10 ms of requests, or 64 KiB of answers, the programs get their turn. Then one frame of output goes behind the answers, also when a lot waits for the server already. In the same way, the worker listens again after it sent for 10 ms. Only what an old connection still holds when it closes is done in one go.

### Known limits

- **A folder on a dead network mount can stop a worker**, and so the output of all programs of the project, until the system gives up: a `start` waits until the system has entered the folder and started the command. To solve before remote folders.

## The link to a client

A client is the app, the command line, or another server. It connects to the Unix socket `socket` in the folder of a [profile](architecture.md#the-worker-is-small-on-purpose), which only the user can open. This link counts its own versions, from 1.

The [frames](#frames) and [messages](#messages) are the same, with these differences:

- Only the kinds 1 (hello) and 2 (message) exist so far. The server refuses another kind with `unknown_message`.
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

A server that does not know the `role` says hello all the same, so that the client finds out who is too old.

**The server has a limit for connections:** 256, or fewer when the system allows it few open files. One more gets an error with the reason `no_room` and `id` null in the place of the hello, and is closed. This can come before the client wrote its own hello, so read also when that write fails.

The server closes the connection when the first frame is no good hello, when none came in 5 seconds, or when a second one comes. When the versions do not fit, it still says its hello, and then refuses every request with `version`.

### Methods

| `method` | `params` | `result` |
| --- | --- | --- |
| `commands.list` | | `commands`: a description of each |
| `commands.describe` | `command`: a name | One description |
| `commands.call` | `command`, `args`: an object | `revision`, `saved`, `result` |
| `state.get` | | The [state](#the-state) |
| `events.subscribe` | `after`: `run` and `revision`, optional | `{}`, and then [events](#events) |

**A description** has `name`, `about`, `args`, and `result`, and `short` when a person can type a second name for it. `args` and `result` are lists of fields, each with `name`, `about`, `type`, and `optional`. A type is `"text"`, `"path"`, `"project"`, `"tab"`, `"pane"`, `"percent"` (a number above 0 and up to 100; the server rounds it to 0.01), `"whole_project"` and `"whole_worker"` (as in the state), `"program"` (a list of texts: a command and its arguments), `"environment"` (pairs of name and value), `"process"` (`pid`, `group`, `name`), `{"choice":[…]}`, or `{"list":<type>}`. The type `project` is an ID or a name in an argument, and always an ID in a result. The type `pane` is an ID, or in an argument also the text in [`KEA_PANE`](#programs-in-panes). A newer server can have [other types](#choices-that-can-grow).

**`commands.call`** answers when its change is on disk. `revision` is the state after it, and `result` has the fields of the description. When the disk takes nothing, `saved` is false: the command is done all the same, so do not send it again. The server keeps trying to save. A command that changed nothing does not wait for the disk. Its `saved` is false only when the last write failed.

**A command that waits for a worker** runs beside the others of the same client, so answers can come in another order. At most 16 of them run at once for one client, and then the server does not read its next request. A worker that says nothing for 5 seconds makes such a command end with `no_answer`. A command goes on when its client goes.

An argument that the command does not have is refused with `invalid_params`. This differs from a field of a message, which is skipped: a command that skips an argument does something else than it was asked.

### Commands that arrange panes

The words and arguments are in `commands.list`. This is what the commands promise beyond that:

- **`pane.resize` is one saved change, so it is not for each step of a drag.** While a person drags a border, the app only draws it. At the end, it sends one `pane.resize` with the whole distance. Other clients see the border move once.
- **A resize makes a pane larger.** The nearest border on that side of the pane moves away from it, and `by` is in percent of the split that has the border. So each border can move both ways: enlarge the pane before it, or the one behind it. Only the two parts at the border change. It stops when the part behind the border has 1 percent, and `moved` in the result says how far it got. When it cannot move at all, also at the edge of the tab, it is refused with `no_room`.
- **A tab goes with its last pane**, also when that pane is hidden. Its name goes too.
- **`tab.close` closes the whole tab or nothing.** Each pane ends or is hidden, by the rule for [closing a pane](architecture.md#rules), and the result has both lists.
- **`pane.show` with `beside`** gives the pane half of that one, on the right when no `direction` says otherwise. Both are in the same project.
- **`pane.show` without `beside`** brings the pane back to where it was:
  - In its old tab, beside the same part, with the same share of their space. Rounding can change the shares a little.
  - When nothing of that part is in the tab any more, it goes to the edge of the whole tab, on the side where it was.
  - When the tab is gone, it opens a new tab without a name, after the others.
  - When the old tab has no room (256 panes, 16 levels), it is refused with `no_room`, and nothing moves. `beside` can name another place.
- **A hidden pane can only be shown or ended.** Other commands refuse it with `hidden`.

### Programs in panes

- **`pane.split` and `tab.new` start a program** in the new pane: the one in `program`, or else the shell of the user. With `app` = `empty` they start none. They answer when the program runs. When it does not start, there is no pane, and the refusal says why.
- **`program` is separate words.** No shell reads them.
- **`env` is the environment of whoever asks**, and the command line sends its own. Without it, it is the one of the server. The server takes out what belongs to the terminal, editor, or service of the sender (such as `TMUX`, `NVIM`, or `LISTEN_FDS`), and never logs it or repeats it in an error.
- **A program finds its pane** in `KEA_PANE`, such as `5@3fa9c1d2`: the pane and its worker. `KEA_PROFILE` has the profile of the server. The command line sends `KEA_PANE` as it is when a command needs a pane and none is given. The server refuses it with `other_kea` when it does not have this worker for a project, and with `no_such_pane` when the pane is gone. It never takes another pane.
- **`pane.close` and `tab.close`** hide a pane whose program has not ended, or left something that still runs. The others end.
- **`pane.end`** ends the program and all that it started in its session, as in [Ending a program](#ending-a-program). It takes up to about 7 seconds. `left` has the processes that the system could not end. The wish is on disk before the first signal goes out, so when the server stops in the middle, the next one finishes it. Two clients can end the same pane, and both get an answer when it is gone.
- **A terminal has 80 columns and 24 rows** until a client can show it. Its output is kept by the worker. A question that the program asks its terminal gets no answer yet.

### The state

`machine`, `run`, `revision`, `projects`, and `workers`. The words are those of the [architecture](architecture.md#2-the-model).

| | Fields |
| --- | --- |
| Project | `id`, `name`, `folders`, `tabs`, `hidden`: the panes that no tab shows, and `worker`, optional: the ID of the process that holds its programs |
| Tab | `id`, `name` or null, `layout` |
| Layout | `{"pane":<pane>}`, or `{"split":{"axis":…,"parts":[…]}}` |
| Part | `share`, `layout` |
| Pane | `id`, `folder`, `content`: `"empty"`, `{"terminal":…}`, and [others later](#choices-that-can-grow) |
| Terminal | `program`: its ID on the link to the worker, `command`, `state` |
| Hidden pane | As a pane, and `was`, optional: `tab`, `beside`, `direction`, `share` |

- **The `state` of a terminal** is `"starting"`, `{"running":{"pid":…}}`, `{"ended":…}` (as in [the states of a program](#the-states-of-a-program)), `"ending"` (somebody ended the pane, and it goes when nothing is left), or `"lost"` (its worker is gone, and nobody saw the end). It is what the server last knew. If the worker can confirm it is in the state of the worker. The arguments are not in it, because they can hold secrets.
- **A worker** has `id` (8 hexadecimal digits), `project` or null, `state`, and `others`: its programs that no pane has, as in [the list of programs](#the-list-of-programs). `left_out`, optional, says how many more of them there are: `others` has at most 256 KiB as JSON for one worker, and 1 MiB for all, so that the state always fits in a message. Its `state`:

| `state` | What |
| --- | --- |
| `"connecting"` | It starts, or the server looks for it |
| `{"running":{"pid":…}}` | It works |
| `{"orphan":{"pid":…}}` | It works, and no project has it, such as after the saved state was lost |
| `"silent"` | It lives, and does not answer. The server goes on waiting. |
| `"foreign"` | It lives, and belongs to another server. This one leaves it alone. |
| `{"too_old":{"pid":…}}`, `{"too_new":{"pid":…}}` | Its [version](#do-two-versions-fit) does not fit |

- `axis` is `row` (from left to right) or `column` (from top to bottom). A split has at least two parts, and none of them is a split along the same axis. Splits are at most 16 deep, and a tab has at most 256 panes.
- **`was` is the place that a hidden pane left**, and only a hint: its tab and panes can be gone. `beside` is the first and the last pane of the part that got its space, `direction` is the side of that part where the pane was, and `share` is its own part of the space of both, in 1/10,000. The server leaves it out when the pane was alone in its tab, or when the state would get too large.
- `share` in a layout is in 1/10,000 of the split. All shares of a split together are 10,000.
- **An ID is a number** that the server gives once: never to two things, and never again. An ID and a revision are at most 2^53. A change that needs a higher one is refused with `no_room`.
- The whole state is at most 2 MiB as JSON. A change that goes above it is refused with `no_room`.

### Events

After `events.subscribe`, the server sends the notification `events.changed` once at once, and then after each change:

| Field | What |
| --- | --- |
| `run`, `revision` | The state that the client has after this event |
| `projects` | The ID of every project, in order |
| `changed` | Each project that is new or different, whole |
| `workers` | Every worker, whole. Left out when there is none. |

**What a client does with it:** put the projects of `changed` in the place of its old ones, forget each project that is not in `projects`, take `workers` as they are, and keep `run` and `revision`.

- **To come back**, a client gives the last `run` and `revision` in `after`. It gets what is different since then, however long ago that was. Without `after`, or after a new start of the server, `changed` has every project.
- **`run`** is random for each start of the server. A revision has a meaning only within one run: a crash can lose the last ones, and their numbers then come again for something else.
- **An event says what is, not each step.** Several changes can come as one, when the client was slow. Nothing waits for it, and nothing piles up.
- `kea-client` has this rule as `StateCopy`, and `kea events` prints the events. While nobody takes them, the client keeps one event, and joins each new one into it.
- An event can come before the change is on disk. Only the answer to `commands.call` says that it is.
- A second `events.subscribe` takes the place of the first.
- **Do not put something into the project only to get it sent.** What changes often, or is a moment (the status of a program, a title, a bell), gets an event of its own. A client skips an event that it does not know.

### Reasons on this link

These come next to the first four of the [list](#reasons), `version`, and `system`.

| `code` | `reason` | Why |
| --- | --- | --- |
| 100 | `unknown_command` | No command has this name |
| 101 | `no_such_project` | About the ID or the name |
| 102 | `no_such_pane` | About the ID |
| 103 | `name_taken` | Another project has this name |
| 104 | `not_empty` | The project still has panes, in tabs or hidden, or its worker has programs that no pane has |
| 105 | `no_room` | A pane is too small to split, a border cannot move, a split would be too deep, a tab would have too many panes, the state would be too large, or there are too many connections |
| 106 | `no_such_tab` | About the ID |
| 107 | `hidden` | The pane is hidden, and the command needs one in a tab |
| 108 | `not_hidden` | The pane is in a tab, and the command needs a hidden one |
| 109 | `no_answer` | A worker did not answer in time. It can still do it, and the state then shows it. |
| 110 | `no_worker` | The worker did not start, went away, or cannot be used |
| 111 | `other_kea` | `KEA_PANE` is from another server, or from one that lost its state |

### Choices that can grow

On this link, plugins and newer servers bring new values, and an old client cannot be repaired afterwards. So these choices get new values without a new version, and **every client must survive a value that it does not know**, of any form:

| Choice | What an old client does with a new value |
| --- | --- |
| The type of an argument | It shows the command, and refuses only this argument |
| The type of a result | It shows the value by its shape |
| A `choice` in a description, such as the direction of a split or what closing did | It takes the values from the description. In a result, it shows a text that it does not know. |
| The `content` of a pane | It shows the pane in its place, and says that it does not know what is in it |
| A method, an event, a reason, a kind of frame | As on the other link: refuse, skip, a refusal like any other, skip |
| The `role` of a client, for an old server | It says hello |

**The others are closed**, because nobody could draw or read what is around a new value: the `state` of a terminal and of a worker, `axis`, the forms of a layout (`pane` and `split`), the `direction` in `was`, and the two forms of a text and of an `id`. A new value there needs a new version.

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
