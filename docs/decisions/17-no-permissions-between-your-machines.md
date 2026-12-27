# 17. No permissions between your machines

Decided by Oladayo on 27 December 2026: "i dont want anything that needs permissions! no handholding, freedom that is not dangerous is the name of the game!" They want an orchestrator on the Mac with workers on the PC, with no line in any settings.

## Decision

1. **A caller of another machine may do everything** (`control`), over SSH or over a connection that the called server made. No question, no line.
2. **`[allow]` can only give a machine less:** `message` or `read`. The table of levels and its checks stay for that.
3. **What was hidden follows the level:** a machine that is not limited sees all.
4. A program in a pane may start a server on the other machine, as a person's command does.

## What it replaces

In [decision 16](16-no-key-of-its-own-between-machines.md), point 2: the default was `message`. And in the architecture: "the default level must never copy files, screen content, or clipboard" between a work and a personal machine, and "only a person grants". A limit is now one line that the person writes.
