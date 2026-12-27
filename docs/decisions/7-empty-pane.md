# 7. A new pane is a real pane that is empty

Status: decided by Oladayo on 25 December 2026: "i think we need an "empty pane" as default kind of thing". Accepted with the pull request that added this record.

## Question

A new pane in the window starts nothing before the person has chosen. What is there until then?

## What we looked at

- **A place that only the window knows.** The server hears of the pane when a program starts. It needs no new command. But nobody else sees it, a restart loses it, and it goes when one looks elsewhere.
- **A real pane with nothing in it.** The state had empty panes already. It needs one new command, which starts a program in a pane that exists.

## Decision

1. A split or a new tab in the window makes an empty pane at once. So one can lay out a tab first and fill it later. `kea split` and `kea tab new` without a program still start the shell.
2. `pane.start` fills an empty pane, for the window and for an agent. It refuses a pane that has something, so of two that want it, one has it. When the program does not start, the pane stays, empty. Since 27 December 2026 it also takes a pane whose program ended, [as the guide for agents says](../agents.md#when-an-agent-ends).
3. Only a close ends an empty pane. Esc takes back a wrong text and nothing more.
4. A letter chooses only after the person went to the pane. When the keys came there by themselves, because the pane that had them went, the first key is dropped, and so are letters in the half second after it. Else the rest of a word could start a program.

## What it costs

- The window waits for the server before it asks. Keys that are typed meanwhile are kept, in their order.
- Who types a command right after a new tab can start a program with its first letter: "cargo" starts Claude with the starting list. A digit as the key of an entry is safer. The starting keys file says so.
