# 2. Typing delay

Code: branch `trial-2-typing-delay`, folder `trials/2-typing-delay` (see `README.md` in this folder).

Status: measured between the Mac and the PC, in two runs. Accepted with the pull request that added this record. The limit holds for a quiet connection. Next to a very noisy terminal it does not hold yet: there is a weaker goal for now, and milestone B has the task to lower it.

## Question

A key typed on the Mac goes to a program on the PC and comes back. How long does that take on Kea's planned path (`ssh <host> kea connect`, a Unix socket, frames, a worker with a pseudo-terminal), compared with Rex and plain SSH? What limit do we accept? Do we need typing prediction early?

This measures the way there and back, not the drawing. Milestone C measures from key to pixel with Kea v1's timing tool.

## What we looked at

| Reference | Answer | Why |
| --- | --- | --- |
| Kea v1, `protocol.rs` (frames) | **Adapt** | Length, kind, and content stay. Bytes now also have a stream number, because one connection carries many streams. In v1 each terminal had its own connection. |
| Kea v1, `pty.rs` | **Adapt** | The same way to start a program, only shorter |
| Kea v1, `timing.rs` | **Adapt** | One key on its way at a time, and median and slowest percent. It runs inside the app, and this probe must measure any command. |
| Rex, `ssh://` hosts | **Copy** the idea | It also runs the system's `ssh` and joins a socket on the other side, so it uses your keys and settings ([Remote Access](https://www.superlogical.com/rex/docs/linux/remote-access.md)) |

**Rex has no command that attaches a terminal in the current one.** `rex block stream` is in the help, but answers `not implemented`. Its stream for apps is not documented. The nearest honest measure is a Lua script: it writes each key to the pane, the program there answers with a new title, and Rex sends the new title back. That is one way there and back through Rex's server and its terminal state. It is not exactly what the Rex app does. Rex sent titles late when keys came less than about 100 ms apart, so here the keys are 200 to 600 ms apart.

## What we measured

Setup: `trials/2-typing-delay`. The lines are the probe's output, with the spaces shortened and the host replaced by the name of the path. The Mac was on Wi-Fi at home. "Home" is the PC's address in the home network. "Tailscale" went through the relay in Frankfurt the whole time (ping about 45 ms). OpenSSH 10.5p1 on the Mac, Rex 1.0.1 on the Mac and 1.0.2 on the PC.

The **floor** is plain SSH with `ObscureKeystrokeTiming=no`. By default, `ssh` with a terminal holds each key for up to 20 ms, to hide the rhythm of typing. `kea connect` has no terminal, so this does not apply to it.

**Mac to PC, one way after the other:**

```text
home        ssh-default          n=150  median    17.90  p95    72.66  p99    97.34  max   103.83 ms
home        ssh-floor            n=150  median     5.72  p95    54.44  p99    83.00  max    90.89 ms
home        kea                  n=150  median     5.99  p95    65.62  p99    95.37  max    96.42 ms
home        ssh-floor (again)    n=150  median     5.52  p95    54.26  p99    76.24  max    87.52 ms
home        kea (again)          n=150  median     5.95  p95    79.91  p99    97.77  max    98.28 ms
home        rex                  n=100  median     8.01  p95    66.90  p99    97.09  max    99.27 ms

Tailscale   ssh-default          n=150  median    68.22  p95   148.32  p99   166.49  max   172.70 ms
Tailscale   ssh-floor            n=150  median    53.37  p95   126.70  p99   142.85  max   153.91 ms
Tailscale   kea                  n=150  median    54.24  p95   135.24  p99   151.09  max   294.25 ms
Tailscale   ssh-floor (again)    n=150  median    45.42  p95   116.71  p99   133.76  max   250.04 ms
Tailscale   kea (again)          n=150  median    46.28  p95   124.26  p99   135.45  max   145.83 ms
Tailscale   rex                  n=100  median    47.63  p95   126.43  p99   133.09  max   139.79 ms
```

- **At the median, Kea adds 0.3 to 0.9 ms** to the floor. The rest is the network. Rex is about the same or slower, but it does more on this way (see above).
- **p95 cannot be judged from these runs.** The floor itself has 54 ms at home, and ping has such spikes too (maximum 88 ms). Kea's p95 is 8 to 26 ms higher, but the runs came one after another, so each met other spikes.

**A second, very noisy terminal on the same connection:**

```text
home        kea-noise-unlimited  n=50   median    11.12  p95    86.70  p99   109.87  max   109.87 ms
home        kea-noise-256k       n=100  median     9.49  p95    94.97  p99   106.87  max   195.90 ms
home        kea-noise-64k        n=100  median     8.40  p95    78.93  p99    92.07  max    93.64 ms
Tailscale   kea-noise-unlimited  n=50   median   757.08  p95   990.47  p99  1063.53  max  1063.53 ms
Tailscale   kea-noise-256k       n=100  median   103.44  p95   190.46  p99   310.62  max   376.55 ms
Tailscale   kea-noise-64k        n=100  median    47.71  p95   112.35  p99   151.13  max   294.04 ms
```

- **A window of 64 KB for each stream is needed, and it is enough over Tailscale.** Without it, typing takes 14 times longer there.
- **At home, 64 KB is still about 2.8 ms over the quiet floor.** That can be the busy Wi-Fi itself, or Kea. The second run compares with a floor on the same busy network.

**Typed at the same moment, for the slowest keys.** The probe now holds several ways open and types a key into all of them at once, in a random order. Then it looks at the difference of each pair. The floor is there twice: `again - floor` shows how much is only chance. On the PC, with a simulated network that stops for 20 to 80 ms again and again, as Wi-Fi can:

```text
one after the other, three times
pause1 floor                 n=150  median    99.14  p95   142.42  p99   152.74  max   154.67 ms
pause1 kea                   n=150  median    97.29  p95   146.02  p99   156.58  max   157.32 ms
pause2 floor                 n=150  median    93.72  p95   135.73  p99   143.67  max   148.18 ms
pause2 kea                   n=150  median   104.31  p95   138.24  p99   151.71  max   158.90 ms
pause3 floor                 n=150  median    99.23  p95   142.83  p99   150.11  max   151.20 ms
pause3 kea                   n=150  median   100.08  p95   143.57  p99   150.73  max   154.73 ms

at the same moment, three times
lab-tty pairs again - floor  n=300  median    -0.00  p5     -0.08  p95    +0.08 ms
lab-tty pairs kea - floor    n=300  median    +0.01  p5     -0.07  p95    +0.11 ms
lab-tty pairs again - floor  n=300  median    +0.00  p5     -0.06  p95    +0.11 ms
lab-tty pairs kea - floor    n=300  median    +0.01  p5     -0.02  p95    +0.18 ms
lab-tty pairs again - floor  n=300  median    +0.00  p5     -0.07  p95    +0.10 ms
lab-tty pairs kea - floor    n=300  median    +0.02  p5     -0.02  p95    +0.22 ms
```

- **The difference is stable to 0.2 ms**, where runs one after the other differ by up to 11 ms.
- **Keys in turns do not work.** We tried that first (A, then B about 100 ms later). Two equal floors then differed by 53 to 69 ms at p95, because the two keys do not meet the same pause.
- **Its limit:** when the network delays each packet by a random time of its own, two equal floors differ too (6 ms at p95 in our test). Kea looked worse there (14 ms), although it was equal to the floor when typed alone. We think its answer leaves a little later and waits behind the other two. So this measure can make Kea look slower than it is.

**The second Mac run**, typed at the same moment, on Wi-Fi at home. Tailscale went through the relay the whole time. Only the differences are shown; `again - floor` is chance alone.

```text
quiet
home       again - floor         n=300  median    +0.02  p5     -0.15  p95    +0.19 ms
home       kea - floor           n=300  median    +1.60  p5     -0.04  p95    +3.32 ms
Tailscale  again - floor         n=300  median    +0.02  p5     -2.06  p95    +2.06 ms
Tailscale  kea - floor           n=300  median    +0.12  p5     -0.08  p95    +4.54 ms

next to a very noisy terminal, window 64 KB
home       again - floor         n=300  median    +0.03  p5     -0.20  p95    +0.27 ms
home       kea - floor           n=300  median    +2.97  p5     +0.02  p95    +6.44 ms
home       kea - floor, again    n=300  median    +3.25  p5     +0.02  p95    +6.70 ms
Tailscale  again - floor         n=300  median    +0.02  p5     -2.97  p95    +3.22 ms
Tailscale  kea - floor           n=300  median    +0.21  p5     -0.11  p95   +10.60 ms

next to a very noisy terminal, window 16 KB
home       kea - floor           n=300  median    +2.10  p5     -0.04  p95    +6.38 ms
Tailscale  kea - floor           n=300  median    +0.17  p5     -0.11  p95    +8.78 ms

with Rex as a third way
home       kea - floor           n=100  median    +1.60  p5     -0.08  p95    +4.15 ms
home       rex - floor           n=100  median    +2.68  p5     +0.39  p95    +5.92 ms
Tailscale  kea - floor           n=100  median    +0.21  p5     -0.07  p95    +6.67 ms
Tailscale  rex - floor           n=100  median    +1.24  p5     +0.19  p95    +8.34 ms
```

- **Quiet: Kea is inside 2 ms at the median and 5 ms at p95**, on both paths.
- **Next to a very noisy terminal it is not.** At home: about 3 ms at the median and 6.5 ms at p95, in two runs. Over Tailscale: 10.6 ms at p95, where chance alone is about 3.
- **A smaller window is not the answer.** 16 KB helps only a little, so the window is not the main cause of what is left. What a small window costs for large output was not measured.
- **Kea is nearer to plain SSH than Rex**, on both paths, at the median and at p95. With three ways at once and 100 keys, one value of Kea was over 5 ms (6.67 over Tailscale). We count it as neither a pass nor a fail.

**The simulated networks** agree with the real ones: Kea was within 0.3 ms of the floor with 2 ms and with 72 ms each way, and Rex within 1 ms.

**The connection:**

```text
home        new-connection       n=10   median   291.69  p95   369.66  p99   369.66  max   369.66 ms
Tailscale   new-connection       n=10   median   766.19  p95   843.07  p99   843.07  max   843.07 ms

simulated, no network from one moment on
drop1: options []: exit 124 after 43 s without a network
drop3: options [-o ServerAliveInterval=2 -o ServerAliveCountMax=2]: exit 255 after 5 s without a network
```

- **SSH does not notice a lost network by itself.** It still waited when we stopped it after 43 s. With its check every 2 seconds, it ended after 5 s.
- **1Password did not ask** in six or more new connections, as far as their times show. Its [documentation](https://www.1password.dev/ssh/agent/authorization) says that keys work only while it is unlocked, and that older installs can ask for each terminal tab. So a reconnect after sleep can wait for an unlock.
- **SSH options change nothing that we can see.** `IPQoS=ef` and compression: 6.10 and 5.85 ms at home, against 5.99. OpenSSH sets `TCP_NODELAY` itself (read in the source of 10.6, `packet.c`).

**A trap for the real `kea connect`:** do not use Rust's `io::copy` between the socket and stdout. On Linux it uses `splice`, which held the pipe's lock while it waited for the socket. The other side of the pipe hung, and could not even be killed. A plain read and write loop works.

## Decision

Recommendation:

1. **The limit for milestone C is a difference, typed at the same moment as plain SSH on the same network.** So it can be measured on a network with spikes. Plain SSH runs twice, to show the part that is chance.
   - **Median: at most 2 ms** more than plain SSH.
   - **p95: at most 5 ms** more than plain SSH. Chance alone was 0.2 ms at home and 2 ms over the relay.
   - **Next to a very noisy terminal: a goal of 4 ms at the median and 10 ms at p95 for now.** The stricter limit failed there. The run over Tailscale was slightly over the goal too (10.6 ms). Milestone B has the task to lower this: send the bytes of the pane that the person types in before the bytes of other panes, on both sides, and measure again. That idea is not tested.
2. **Typing prediction stays later.** Kea's part is under 1 ms, so a faster path cannot help. At home, the median of 6 ms does not need it. Over Tailscale, 45 to 54 ms is the network, and a direct address (below) removes most of that at home. Prediction would also hide the spikes of the Wi-Fi. Look at it again after the first full day of work in milestone C.
3. **SSH stays the only remote path**, with three conditions: a window of 64 KB for each stream from the first day (keep it until milestone B measured large output too), a check that the other side is alive, and one connection for each machine.

## What it costs

- A window limits how fast a noisy terminal goes over a slow network: 0.45 MB/s in the simulated relay, against 2.3 MB/s without. Nobody reads that fast. A window that grows by itself can come later.
- The limit does not count what the noisy terminal does to the network itself. Plain SSH next to it has that delay too.
- A check every 2 seconds sends a little traffic all the time, and 5 seconds without a network end the connection. Reconnecting must be cheap and invisible.
- A reconnect takes 0.3 s at home and 0.8 s over Tailscale, and longer when 1Password is locked.

## Proposed change to the architecture

**Section 5, "Connection".** Add at the end:

> A machine can have more than one address, such as one in the home network and one in Tailscale. Kea tries them all, and uses the first one where the right server answers. It chooses again at each reconnect.

Why: at home, Tailscale went through Frankfurt and added about 40 ms to each key, although both machines were in the same network.

**Section 5, "Channels".** Old:

> Each stream has its own flow control, so one noisy terminal cannot block the others or the commands.

New:

> Each stream has its own flow control: the sender may have at most 64 KB on its way that the other side did not take yet. So one noisy terminal cannot block the others or the commands. Without this, typing over a relay took 14 times longer (trial 2).

**Section 5, "Reconnecting is normal".** Add:

> Neither SSH nor TCP notices a lost network quickly. Both sides check that the other one is alive, and give up after about 5 seconds.

**Section 9.** Add to the list at the top:

> - A machine is one entry in the sidebar, also when it has several addresses. When the network changes, Kea reconnects over the fastest address that answers, and the work goes on.

**Section 9, "Typing delay (to prove)".** Old:

> **Typing delay (to prove).** The leader and hints are local. Text goes to the server and back. Milestone A measures this and sets a limit. If it is too slow on a bad network, showing typed text before the answer comes is a later step, for terminals first.

New:

> **Typing delay.** The leader and hints are local. Text goes to the server and back. On a quiet connection, Kea may add at most 2 ms at the median and 5 ms at p95 (the slowest 5 of 100 keys) to plain SSH, typed at the same moment on the same network. Next to a very noisy terminal the goal is 4 ms and 10 ms for now, and milestone B must lower it: the bytes of the pane that the person types in go before the bytes of other panes. Record 2 says how to measure it. On a slow network the network itself is the delay. Showing typed text before the answer comes is a later step for that, for terminals first.

## Not checked

- The server and the worker were one process here, without a terminal engine. Trial 4 separates them, so milestone B must measure again.

- 1Password when it is locked, in a new terminal tab, and after a long sleep.
- A direct Tailscale connection, a cable, and a Mac away from home.
- Several addresses for one machine. That is only a proposal.
- What a person feels as slow. The limit is what the path can reach, not a test with people.
- A network that loses single packets. Only a full loss was tested, and only simulated.
