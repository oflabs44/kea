# 11. The picker searches with ripgrep's libraries and `frizbee`

Status: built on 25 December 2026, after a trial on the same day. Oladayo decided that there is one picker: "i would even have it as an idea of pcikers, cos you could then reuse it to pick anything? word search files, etc etc", then "yes to picker", and "please no overengineering". The libraries, and the rest below, are the choice of the agents who tried and built it.

## Question

The picker is one window of Kea's to pick anything: files, text in files, symbols, and more. Listing and matching run in the server on the project's machine, the window gets only the rows it shows, and a new letter stops the search before it. Which libraries do that with the least code of our own, and are alive?

## What we looked at

Registry and repositories as of 25 December 2026. "Brings" counts the crates on Linux, and in brackets those that Kea does not have yet. The build is a clean release build of that library alone, once, on a busy machine.

| Library | Answer | Last release, last commit | Licence | Brings | Build |
| --- | --- | --- | --- | --- | --- |
| [`ignore`](https://github.com/BurntSushi/ripgrep) 0.4.35, `grep-searcher` 0.1.18, `grep-regex` 0.1.15, `grep-matcher` 0.1.10 | **Copy** | 22 November 2026, 23 December 2026 | MIT or Unlicense | 26 (21), all four together | 6 s |
| [`frizbee`](https://github.com/saghen/frizbee) 0.13.0 | **Copy** | 13 August 2026, 18 November 2026 | MIT | 1 (1) | 2 s |
| [`nucleo`](https://github.com/helix-editor/nucleo) 0.5.0 | **Differ** | 2 April 2024, 22 June 2026 | MPL-2.0 | 17 (14) | 3 s |
| `nucleo-matcher` 0.3.1, the same repository | **Differ** | 20 February 2024, 22 June 2026 | MPL-2.0 | 3 (2) | 2 s |
| [`fff-search`](https://github.com/dmtrKovalenko/fff) 0.12.1 | **Differ** | 15 December 2026, 15 December 2026 | MIT | 130 (101) | 204 s |

The highest Rust version that one of them asks for is 1.96 (ripgrep's). `mise.toml` has 1.100.1. `nucleo` and `fff-search` name none.

## What the trial measured

The code is in `trials/6-picker` of the branch `trial-picker`. Two public trees: **big** is OpenCode's clone with its installed packages (117,172 files), **small** is the same clone with its ignore rules (15,957 files). All files were in the system's cache.

**Speed**, in milliseconds, the lowest and the highest of three runs. The PC has 24 threads, and other agents were building on it. So a run counts only when more than 80 percent of the processor was idle just before and just after it.

| Big tree | `ignore` and `frizbee` | `ignore` and `nucleo` | `ignore` and `nucleo-matcher` | `fff-search` |
| --- | --- | --- | --- | --- |
| First 50 files, nothing typed | 0.8 to 1.0 | 0.7 to 1.3 | 0.8 to 0.9 | 72 to 93 |
| All files | 38 to 47 | 47 to 75, with its copy | 42 to 47 | 71 to 91 |
| Each letter of `terminla` | 1.5 to 6.6 | 0.8 to 7.5 | 2.0 to 7.1 | 0.2 to 3.7 |

| Small tree | `ignore` and `frizbee` | `ignore` and `nucleo` | `ignore` and `nucleo-matcher` | `fff-search` |
| --- | --- | --- | --- | --- |
| First 50 files, nothing typed | 0.9 to 1.7 | 1.0 | 0.8 to 1.0 | 21 |
| All files | 8 to 11 | 11 to 12, with its copy | 8 to 9 | 20 to 21 |
| Each letter of `terminla` | 0.2 to 0.9, once 9.2 | 0.1 to 1.0 | 0.3 to 0.9 | 0.1 to 1.2 |

The first 50 of `ignore` come in no order. The right ones, the last opened, Kea knows without a walk.

| Text in all files | Ripgrep's libraries | `fff-search` | `fff-search` with its index |
| --- | --- | --- | --- |
| Big: first 50 of a common word (`useState`) | 14 to 16 | 27 to 46 | 18 to 20 |
| Big: a rare word (`createOpencodeClient`, 40 matches) | 64 to 69 | 57 to 76 | 31 to 33, after 282 to 403 for the index |
| Small: a word with 8 matches (`useState`) | 12 to 13 | 15 to 18 | 12 to 16 |
| Small: a word with 40 matches (`createOpencodeClient`) | 7 to 8 | 5 to 6 | 3, after 51 to 61 for the index |
| Big: from "stop" to the end | 0.8 to 2.7 | 1.9 to 11 | the search was over before |

From "stop" to the end for the others: a walk through the big tree 4.1 to 4.6. A search of 2.3 million names: `frizbee` 0.8 to 1.2, `nucleo-matcher` 0.9 to 1.1, `nucleo` less than 0.1.

**On a busy PC** (load 17 to 45, the same program) a letter took `frizbee` up to 55 ms in the big tree and 13 ms in the small one, and the others up to 105 ms.

**Memory**, with the list of the big tree: `frizbee` 30 MB for the whole process, `nucleo` 46, because it needs its own copy of each name, `fff-search` 48. In the small tree 11, 13, and 30. The most at any time was 30, 46, and 51 in the big tree, and 38 for `fff-search` in the small one. After a text search in the big tree: ripgrep's libraries about 50 MB, `fff-search` about 180, and 280 with its index. Ripgrep's took 227 MB before we gave them a limit of 1 MB for one line: each thread kept the longest line that it had seen.

**Stopping a search.** `ignore` and `grep-searcher` ask our code after each file and each hit. `frizbee` has no way to stop, so we give it the list in parts of 65,536 names and look between them. `nucleo` stops with one call. `fff-search` can stop a text search, but not a search of names. A search of names is so short that this matters only for far longer lists.

**The order.** Each library gave the same rows in the same order each time, 21 times out of 21. The first rows of five queries on the small tree, with fzf 0.75 to compare:

| Query | `frizbee`, set up as below | `nucleo` | `fff-search` | fzf |
| --- | --- | --- | --- | --- |
| `readme` | `README.md` | `README.md` | `README.ar.md`; `README.md` is not in the first ten | `README.md` |
| `package tui` | `packages/tui/AGENTS.md` | the same | `packages/tui/package.json` | the same |
| `sidecar` | `wsl/sidecar.ts` | the same | `sidecar-credentials.test.ts`, `sidecar.ts` is fourth | the same |
| `sess list` | `session/list.ts` | the same | `help/session.list.txt` | the same |
| `terminla` (a typing error) | `terminal/label.tsx` | the same | `terminal-landscape.jpg` | the same |
| `pty_handoff` (the files have `-`) | `pty-handoff.ts` | nothing | `pty-handoff.ts` | nothing |

`frizbee` needs two things for this. As it comes, it gives points for the same case, so that `readme` found `read-image.spec.ts` and `README.md` was not in the first ten: we set `matching_case_bonus` to 0. And the shorter path must win a tie: the list is sorted by length, and `frizbee` breaks ties by the order of the list.

**Last opened first** needs nothing more: those files go to the start of the list. With an empty query they come first, and with a query they win each tie. In a try with one file, it came first for `sess list`, `list`, `dialog list`, and `tui`.

**Code of our own**, lines without comments: the list 34, `frizbee` 30, text 57: 121 together. With `nucleo` in place of `frizbee` 131, with `nucleo-matcher` 121. `fff-search` 58 for all three. The marks for the matching letters are not in these numbers.

## Decision

`ignore` lists, `frizbee` matches names, `grep-searcher` with `grep-regex` searches text.

- **Against `fff-search`,** which needs half of our code: it brings 101 crates, with libgit2, a database, and a file watcher, and it wants to own the list, its state, and its threads. Kea needs a matcher for commands, symbols, and panes too, and this one is only for files. It leaves out `node_modules` only when the folder is not a Git repository, and with the default features neither that nor `.gitignore` can be switched off.
- **Against `nucleo`:** no release since April 2024, a fix that its users ask to have released ([#86](https://github.com/helix-editor/nucleo/issues/86)), and an open report of 8 December 2026 that it can read an item that is not written yet ([#109](https://github.com/helix-editor/nucleo/issues/109); we did not check it). It takes no typing errors. It is the smoother one to stop, and its order is good without a setting.
- **The licence of `nucleo`** would not be a problem. MPL-2.0 holds for each file: who gives out Kea must offer the source of `nucleo`'s own files, with changes to them, and say so. Kea's files stay MIT.

**No index and no watcher.** The picker lists the files anew each time it opens. The rows are there at once, and a list that is never old needs no code to keep it right.

## How it is built

It is the folder `pick` in `kea-server`, and no new crate, because only the server uses it. It is not in the worker: each machine has its own server, so the search is already where the files are. [The protocol](../protocol.md#the-picker) has the messages and the limits.

- **One thread for each open picker,** which nobody waits for. It lists the files, answers the last query, and ends when the picker is closed or its client is gone. A client has one picker, so it needs no number for it.
- **A search looks at one number to know if it is still wanted,** after each file, each part of the names, and each 8 KB of a file's text. So a new letter, a close, and the time limit all stop it in the same way, also inside a very large file.
- **Half of the cores for all open pickers together, at a low priority.** At first each search had half of the cores for itself. With 20 at once, that was 287 threads: see below.
- **The rows of a text search never move.** They show only files before which every file is done. Else a line could go down just as somebody presses Enter.
- **The open files come first.** The server knows the files in the editor panes, and in which pane somebody typed last. It does not know files that were closed, so those have no place of their own.
- **Memory goes back to the system** when a picker closes. Each search has new threads, and glibc keeps what a thread had.

**A source, as data:** `files` and `text` in the enum `Source`, a question, and since 26 December 2026 those of the table below in `What` (`pick/given.rs`). The first has all rows at the start, and each query picks some. For the second, each query is a new search. A row is the same for both: a text, its marks, and a place to open. The trial's table for the next sources still holds:

| Source | Rows | Enter |
| --- | --- | --- |
| a choice from Neovim | All at the start, from Neovim | Back to Neovim |
| diagnostics, symbols of a file, quickfix, location list | All at the start, from Neovim | Open |
| symbols of the project | Anew for each query, from Neovim | Open |
| changed files | All at the start, from Git | Open |
| commands | All at the start, from the registry | The row's own command |
| projects, tabs, panes | All at the start, from the server's state | `focus` |

What Enter does is the same for the two sources of today, so the code has no word for it yet.

**The command panel of step 4a is the same window:** after `:`, the line belongs to Neovim, each key goes to it, and the rows are its own completion. So "who owns the field, Kea or Neovim" is one explicit state there.

## What we measured with it

A release build, from outside, through the socket, on 25 December 2026. The PC has 24 threads and was mostly idle. The same trees as in the trial: small has 15,782 files, big 118,467 (the same project with `all`). The lowest and the highest of three runs, in milliseconds.

| | Small | Big |
| --- | --- | --- |
| First 50 files, nothing typed | 11 to 14 | 21 to 29 |
| All files | 11 to 14 | 65 to 73 |
| Each letter of `terminla` | 0.4 to 0.8 | 2.1 to 6.0 |
| Text, `useState`: the first lines, all lines | 9 to 11, the same | 11, 75 to 87 |
| Text, `createOpencodeClient`: the first lines, all lines | 8 to 10, the same | 11, 76 to 86 |

While other agents kept the PC about a quarter busy, a letter took up to 2 ms in the small tree and 16 in the big one, and all lines of the big tree up to 0.9 seconds.

**Typing in a terminal beside it:** from the key to its echo from `cat`, 300 keys each, while clients search the big tree for text again and again.

| Searches at once | Low priority (built): median, p95, most | Normal priority |
| --- | --- | --- |
| None | 0.14, 0.31, 0.53 | 0.08, 0.24, 0.35 |
| 1 | 0.28, 0.40, 0.62 | 0.26, 0.36, 0.46 |
| 20 | 0.55, 2.9, 36 | 5.9, 41, 95 |

**Memory** of the whole server: 9 MB at its start, about 35 after pickers in the small tree, and 80 in the big one. After 20 at once in the big tree it was 850 MB at most, and then 157. Without giving it back, 592 stayed.

**The review, on the same day,** let all open pickers share the threads that one had before. The same measurement with 250 keys for each number, a busier PC for the second program, once each:

| Searches at once | Threads for each: median, p95, most; threads; most memory | Shared (built) |
| --- | --- | --- |
| 1 | 0.30, 0.46, 0.7; 15; 170 MB | 0.22, 0.38, 0.6; 13; 83 MB |
| 5 | 0.54, 2.35, 13.9; 75; 340 MB | 0.24, 0.39, 0.5; 20; 266 MB |
| 20 | 0.47, 3.84, 11.5; 287; 774 MB | 0.27, 0.58, 3.7; 56; 639 MB |

What is left of the memory is mostly a list of files for each picker. A queue for searches would be no simpler, and one folder that does not answer would hold up all others.

## The window

Built on 25 December 2026. The panel of Kea has two more lists, `pick.files` and `pick.text`, and each is an action with a key that a person can change (`e` and `t` after the leader).

- **The field is Kea's own,** so a letter shows at once, also over a slow line (1 to 2 ms on this PC, the same with 80 ms each way). The rows from before stay until new ones come.
- **Enter opens the row that one saw.** When a better row comes less than 0.15 seconds before the key, it is still the one from before.
- **It opens where the person works:** in the editor pane of the tab that had the keys last, or else in a new one. Ctrl+Enter always makes a new one. It goes through the queue of the editor's keys, because only a key ends Insert mode.
- **The name of the file itself counts more** than its folders: 6 points when folder and name together have all words, and the name has the last one letter for letter. Without that condition, `terminla` found `terminal-landscape.jpg`. With 30 queries in two trees, 27 instead of 26 have their file in the first three, and none got worse. `timline next` went from place 23 to the first.
- **The field never moves.** The card keeps its width, and old rows stay until new ones come. Its height changes only when the first row comes or the last one goes: without a row there is no preview and no line beside it, and the card is as small as that of `:` with no match.
- **The preview comes as plain text.** The server reads at most 80 lines, one file at a time, and the list never waits for it.
- **Its colours come from the Neovim that runs for that folder,** by a second request that nothing waits for (`pick.colours`). Nobody sees it there: a parser needs no buffer. It gives the names of its highlights. The window has the same look for them as in the editor (`look.rs`). There is no second highlighter and no second table.
  - It parses from the start of the file when that is at most 32 KB before the lines, because PHP and Svelte mean nothing without it. Else it begins at the first line of the preview, and can be wrong inside a long comment. 8 KB after the lines count too.
  - It has 25 ms for the parser and 25 for the query, and the server waits 0.5 seconds. The first text of a language has 250 ms for the parser, because Neovim loads it then. The parser looks at the clock only between two steps, and a text that is no code can be one step of seconds. So Neovim first parses it in pieces of 4 KB, and stops when one takes 15 ms twice, or all take 50 ms together. With 21 texts of nonsense, that held Neovim for 0.26 seconds at most, and without it for up to 11. One case is left: 1200 HTML tags inside each other hold it for 1.3 seconds, in one step that nothing can stop.
  - **Without a parser for the language, it takes Neovim's older colours** (`syntax/<type>.vim`), as the editor does. Neovim itself brings only parsers for C, Lua, Markdown, Vim, its help, queries, and diffs. The older colours need a buffer. It is there for one step, with every autocommand off, and then gone. The syntax file runs while it is still empty: some, such as the one of XPM pictures, run commands that they make from the text, and nobody opened this file.
    - The first line of the text and the last 200 before the preview count. With them, the names were those of the editor in 12 files of 11 languages at 3 places each, but for at most 75 characters of 2,000 to 4,000, and one place inside a JavaScript text of more than 200 lines. More lines take longer.
    - Neovim goes from line to line, and Kea looks at the clock before each. All lines together have 0.1 seconds, as much as a parser has with its pieces and its query. A line of more than 400 bytes stays plain and counts as empty, because Neovim cannot stop inside one: a line of 1,000 bytes of nonsense took 2 seconds. With 468 texts of nonsense, that held Neovim for 0.18 seconds at most, and for 0.36 while the machine was very busy. PHP, the slowest one, can stay plain then.
    - With `syntax off` there are none, as in the editor. A colour scheme of the person changes nothing: only the names count, and Kea has its own colours for them.
  - More than 20,000 marks of a parser are none, so that the answer stays far below the largest one of the protocol (4 MB).
  - The preview stays plain without a running Neovim (none is started for it), for a language with neither a parser nor older colours (such as Svelte), when Neovim is busy or asks something, and when the text is not UTF-8 or has more than 32 KB in these lines.
  - Letters that a search found have the mark of a search in the editor behind them, also in plain text. A colour of their own was too near to that of a string.
  - On this PC, the lines come in 0.3 ms as before, and the colours 3 to 5 ms after them (95 of 100 in 9 ms).
  - What a language server says of a word is not in these colours, so an editor can show a few more.
- **After 2 seconds without an answer,** the panel says whether the disk or the line does not answer. One can type on, or close it.

## Rows from any program

Oladayo asked for it: "any plugin, or app or even the agent" can put rows and questions into the picker (`kea pick show`).

- **One description of a row** (`PickRow`) serves the files, the lines, the folders, and the rows of a program. A plugin will give the same.
- **It is a question, and the server keeps it,** because a command of an agent ends after some minutes and the person answers later. Rows stay in the order of the program. They are read to their end first.
- **It never takes the keys.** It opens by itself only when the person typed its command, and its pane has the keys. The sign is in the terminal: the command is the one in front, and the terminal collects lines. Below an agent it does not, because its screen takes each key. Every other question waits, and the key for the next waiting agent opens it.
- **Escape is a no, and leaving is not.** The field says "Esc says no". After a click beside it, the question waits again.
- **Enter waits for the rows of the last letter,** because a wrong answer cannot be taken back. A file can be closed.
- **Not built:** to choose several rows, and rows that come while the picker is open.

## What it costs

- Three settings of our own must stay right: no points for case, the shorter path first, and one typing error for each four letters. A test with the queries above guards them.
- `frizbee` has one main author, and is before 1.0. It has much `unsafe` code for speed. A change to another matcher touches about 30 lines.
- With typing errors allowed, a long query still matches many files. Only the first rows are of use, and the number of matches says little.
- A file with a line longer than 1 MiB is searched up to that line. Ripgrep's program has no such limit.
- 23 more crates in the lock file.

## Not checked

- macOS at run time. There a new thread does not get the class of the one that starts it (Apple's `sys/qos.h`), so our own threads each ask for the low one. Those of `ignore` and `frizbee` keep the usual one.
- A file system that is not in the cache, and a network drive. One that does not answer keeps the thread and the place of its picker until it does, also after a close; a command gives up after 25 seconds, and a window hears nothing. After 32 of them, no picker opens.
- Typing over a slow link: there is no window yet.
- The `unsafe` code of `frizbee`, line by line. A minute of odd names and queries (920,000 rounds, each name between two pages that nobody may read) read nothing outside. In 22 rounds it named a letter after the end of a name, which `in_name` leaves out.
- The reports in the repositories.
