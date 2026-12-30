# 20. A conversation belongs to its project

Agreed with Oladayo point by point on 29 December 2026. It began with: "the location of a project determines where the "durable parts" of that project lives: notes, readme, conversations....whole shebang", and "we said the conversations should be saved in a harness agnostic way too". A harness is the program of an agent, such as Claude Code.

**This changes the architecture.** It said that Kea never "stores a conversation". It also ends the place for guests of [decision 18](18-one-owner-and-helpers.md).

**Most of it is not built.** [What is built](#what-is-built-today) has the list.

## The words

1. **Server:** one Kea on each computer. It runs things: agents, terminals, editors. Servers talk to each other directly.
2. **Client:** a window. It shows all servers that it can reach, and holds nothing of its own. Two clients on one project change nothing.
3. **Account:** your own Cloudflare account. It keeps things and runs no agents.
4. **Project:** keeps README, notes, tasks, and conversations. It is **remote** (in the account) or **local** (on one server). Everything of it is in that one place.
5. **Conversation:** belongs to a project. It is active on exactly one server at a time.
6. **Code:** in Git, and not part of the project.

## The rules

1. **Remote:** the conversations of a project can be active on different servers. The account has the list of which is where, and that list is the lock.
2. **Local:** the project is completely on one server, with all its agents. Agents on two servers need a remote project.
3. **Saving:** after each finished turn, in two forms. Without internet, it is sent later.
   - **The common form,** the same for Claude Code, Codex, and Pi: for people, clients, and other agents.
   - **The agent's own file:** for the same agent, which goes on from it with its whole memory.
4. **Code that is not pushed** is saved with the conversation of a remote project: only the newest state, and at most 50 MB. If it is more, Kea says "push first", and saves the conversation all the same. Ignored files, such as `.env`, stay behind. Kea never pushes to GitHub by itself.
5. **Where:** for a remote project, in R2 in the account. R2 is Cloudflare's store for files. For a local one, in Kea's own folder on that server. Its code is packed only at a transfer.
6. **Transfer** makes a conversation, or all of a project, active on another server. An agent finishes its turn first.
   - **Remote:** the new server pulls the last saved state. The old one may be off, and does not go on with it when it comes back.
   - **Local:** the project goes as a whole, because of rule 2. It goes directly from one server to the other, and both must be on.
7. **Remote to local:** first all agents are transferred to that server. Then Kea fetches everything, checks it, and deletes it in the account, also the Git repository, after one line that says so. If something is missing, nothing is deleted. Removing a project from Kea deletes nothing. *Changed on 30 December 2026: [record 22](22-archive-and-remove.md). Archiving deletes nothing, and removing deletes all data of the project.*
8. **Who can read:** each computer that joined the account can read all remote projects. It fetches a conversation only when you open it there.

Two smaller points can still change: saving begins on the day it is built, and Kea does not search the old files of agents. How the common form looks, and the names of the folders, come with the code.

## Why

- **One answer to "where is it?"** Goal, notes, and tasks already live with the project. Only the conversation, which has most of what was found out and said, was left with the computer where the agent ran.
- **The files of an agent are no safe place.** Claude Code deletes its own after 30 days, unless its settings say another time.
- **Two forms, because each does what the other cannot.** An agent goes on with its whole memory only from its own kind of file. The common form can be read whichever agent it was with, and another agent can go on from it.
- **One server at a time, because the agents do not guard it.** In a trial, one conversation went on at two computers. When the two parts were joined, one side was forgotten, without an error.
- **After each turn, so that the first computer may be off.** That is also why the code goes along: a conversation about changes that are not there is of little use.

## What is built today

| | Today |
| --- | --- |
| README, notes, tasks, and threads of a remote project are in the account | Built |
| Servers talk to each other directly | Built |
| The common form, read from the file of Claude Code | Built: `kea conversation show` |
| Saving conversations, in both forms | Built for Claude Code, on the computer where it ran: `kea conversation list` and `open`. **Not built:** sending them to the account, Codex, and Pi |
| The list of what is active where, and the lock | **Not built** |
| Saving code that is not pushed | **Not built** |
| Transfer | **Not built** |
| Remote to local deletes it in the account | **Not built.** `kea project local` takes the name, tasks, and threads out of the account. The Git repository stays there |
| Removing a project deletes nothing | **Changed:** archiving deletes nothing, and removing deletes all data of the project ([record 22](22-archive-and-remove.md)). Both are built |
| A local project is completely on one server | **Not so yet.** What it starts on another computer still gets a place for guests there |

## What it costs

- **Whole conversations are in the account,** for remote projects: what you and the agent wrote, and what the agent read, also passwords and keys in it. The same is true for code that is not pushed. Kea does not look for secrets. Oladayo knew this when they decided.
- **A limit under `[allow]` does not change who can read them.** It is about what a computer asks another one, not about the account.
- **`kea cloud login` needs one more right,** to R2. It covers all of R2 in the account. Where R2 is off, Cloudflare first wants a checkout, by you.
- **They need room,** and two forms need more than one. In a trial with the file of Claude Code, a conversation of one turn was 190 KB, or 54 KB packed. Each small turn added 2 to 4 KB, packed.
- **The files of the agents can change with each version.** Only Pi documents its own. So a reader can break, and must say what it could not read.
- **The common form loses something** that only one agent has. The agent's own file still has it.
- **A helper on another computer needs a remote project,** and so a Cloudflare account that both computers joined.
