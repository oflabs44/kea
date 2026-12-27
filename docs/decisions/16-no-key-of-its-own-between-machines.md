# 16. No SSH key of its own between machines

Decided by Oladayo on 27 December 2026: "yes do that", to "May I change the plan so that the two Keas use your normal SSH connection, without a key of their own?"

## Why

Section 9 said that a server uses a key of its own, limited on the other side to `kea connect` with its name. An agent runs under the same account as the person, so it can use the person's key anyway. A second key protects nothing more, and it would change `~/.ssh` on both machines.

## Decision

1. **A server reaches another machine over the person's normal SSH**, as `--on` does already.
2. **The called server enforces the three levels** (message, read, control) for a caller in a pane of another machine.
3. **This is a guard against mistakes, not a wall.** The caller says itself that it is in a pane. A program that wants more can leave that out.
