# 20. A conversation belongs to its project

Decided by Oladayo on 29 December 2026: "the location of a project determines where the "durable parts" of that project lives: notes, readme, conversations....whole shebang". And on the same day: "we said the conversations should be saved in a harness agnostic way too". A harness is the program of an agent, such as Claude Code.

**This changes the architecture.** It said that Kea never "stores a conversation".

## Decision

1. **Server:** one Kea on each computer. It runs the programs: agents, terminals, editors.
2. **Client:** only a window. It holds nothing of its own, and shows every server that it can reach.
3. **Account:** your own Cloudflare account. It keeps things and runs no agents.
4. **A project lives in one of two places:** in the account, or local on one server. All its durable parts are there: README, notes, tasks, conversations.
5. **A conversation belongs to the project,** and not to the agent or its computer. For a project in the account, that includes what the agent read.
6. **The project has each conversation in one common shape of Kea,** the same for Claude Code, Codex, and Pi.
7. **An agent runs on one server and works for a project.** Where it runs says nothing about where the project lives.
8. **Code is in Git,** with a clone on each computer. It is no part of the project.

[The architecture](../architecture.md#what-lives-where) has the table of what lives where.

## Why

- **One answer to "where is it?"** Goal, notes, and tasks already live with the project. Only the conversation, which has most of what was found out and said, was left with the computer where the agent ran.
- **The files of an agent are no safe place.** Claude Code deletes its own after 30 days, unless its settings say another time.
- **No agent is special.** Each writes its own kind of file, and goes on only from that kind. In one shape, a conversation can be read whichever agent it was with.
- **The words were mixed up:** "local", "server", "machine", "project", and "account". Each has one meaning now.

## What it changes

- **Kea reads and keeps conversations.** For each agent, something must read its file and make the common shape. Kea still calls no model, and Claude Code, Pi, and Codex still run as they are.
- **Built today:** the README, notes, tasks, and threads of a project in the account are there. Those of a local one are on its server, but a task for a helper on another computer is on the server there.
- **Not built:** Kea keeps no conversation so far. It only knows the command with which an agent goes on, such as `claude --resume …`, and that finds the file only on the computer where the agent ran.

## What it costs

- **Whole conversations are in the account,** for the projects that live there: what you and the agent wrote, and what the agent read, also passwords and keys in it. Kea does not look for secrets. Oladayo knew this when they decided.
- **Each computer that joined the account can read them,** as it can read the rest of these projects. A limit under `[allow]` does not change that: it is about what a computer asks another one.
- **They need room.** In a trial, a conversation of one turn was 190 KB, or 54 KB packed. Each small turn added 2 to 4 KB, packed.
- **The files of the agents can change with each version.** Only Pi documents its own. So a reader can break, and must say what it could not read.
- **A common shape loses something** that only one agent has.

## Open

What the common shape holds at least, and what is lost in it. If the agent's own file lies beside it, so that the same agent goes on with its whole memory. When a conversation is saved, which ones belong to a project, who may go on with one, and what goes when a project is removed or changes its place.
