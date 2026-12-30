# 23. At most one orchestrator on each computer

Decided by Oladayo on 30 December 2026, with a yes to the sentence below.

## The question

"shop" is remote, and the person wants an agent that leads on each of their two computers. The architecture said that a project has one orchestrator or none. Each server already kept its own, so two worked, but the window drew the second one as a helper of the first.

## Decision

1. **"A project has at most one orchestrator on each computer. Normally that is one in all."**
2. **They are equal.** In the sidebar both stand at the left edge, the one of the window's computer first. Each has its own helpers below it, also those on the other computer.
3. **An agent that nobody gave a task** belongs to the orchestrator of its own computer. Where that has none, it belongs to the first one.

## What it costs

Nothing in the state: the field was on each server already. `kea project show` and `kea agents` say what is on their own computer, so for the other one, ask with `--on`.
