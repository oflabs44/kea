"""The same keys to a program that runs in a terminal of its own, such as `kea attach`. It prints, as
`key <microseconds> 0`, how long the answer of echo.py takes to come out. A terminal then still has to
draw it."""

import os, pty, random, re, select, sys, time

pid, fd = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])


def read(until):
    """What comes until then, or until the answer is in it."""
    seen = b""
    while (left := until - time.monotonic()) > 0:
        if select.select([fd], [], [], left)[0]:
            seen = seen[-64:] + os.read(fd, 65536)
            if re.search(rb"\x1b\[1;1H[A-J]", seen):
                return True
    return False


read(time.monotonic() + 1.5)
for _ in range(400):
    start = time.monotonic()
    os.write(fd, b"x")
    if read(start + 2):
        print("key", round((time.monotonic() - start) * 1e6), 0)
    read(time.monotonic() + random.uniform(0.02, 0.045))
os.close(fd)
os.waitpid(pid, 0)
