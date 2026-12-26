# 15. The code of a view runs in a program of its own

Decided by Oladayo on 26 December 2026: "ok", to "May I change the architecture so that the code of plugin pages runs in its own program, and not inside the window of Kea?"

## Why

The script engine has limits for time and memory, but it cannot stop a regular expression. `/^(a+)+$/` on 40 letters kept the window at 100 % of a core with no end, and the terminals in it could not be used. A check at load does not help when the slow text comes later, from the state or a field. A program can always be ended from outside.

## Decision

1. **One program for each pane with a view.** One for each plugin, or one for all, would let one page stop another. It costs about 3 MB of its own memory each (18 MB resident, most of it shared with the others), and starts in under 20 ms (release, Linux).
2. **It is `kea-app` itself**, without a window, as for the check at load. So there is one version of the engine and of `kea.js`.
3. **Only data goes over its pipes**, one JSON line each way: start, draw, event, save, restore, shown. The window reads and checks what comes back as it did before.
4. **The window never waits.** A thread for each view waits, and wakes the window when the answer is there.
5. **No answer in 5 seconds ends the program.** The window does not wait for it, so the limit has room for a busy machine. The next state or load starts a new one. What the view remembered by itself is lost then. After 3 in a row with nothing drawn, only a load starts one.

This is not a sandbox around the program. The limits of the engine are the sandbox, as before.
