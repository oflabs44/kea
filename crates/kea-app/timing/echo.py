"""The program of the timing test: it answers each key with a new letter in the first cell.
With 'flood', it also writes lines as fast as it can, below.
With 'keys', it writes each key that it reads on a line of its own, and no key ends it."""

import itertools, os, sys, threading, tty

tty.setraw(0)
lock = threading.Lock()


def write(data):
    with lock:
        while data:
            data = data[os.write(1, data) :]


def flood():
    line = b"y" * 60 + b"\r\n"
    while True:
        # Each time, because a new size of the terminal ends the scroll region.
        rows = os.get_terminal_size().lines
        write(b"\x1b[3;%dr\x1b[%d;1H" % (rows, rows) + line * 16)


if "keys" in sys.argv:
    while data := os.read(0, 1024):
        write((repr(data.decode(errors="replace")) + "\r\n").encode())
    sys.exit()

write(b"\x1b[2J\x1b[3;1H")
if "flood" in sys.argv:
    threading.Thread(target=flood, daemon=True).start()
for letter in itertools.cycle(b"ABCDEFGHIJ"):
    if os.read(0, 1) in (b"", b"\x03"):
        break
    write(b"\x1b7\x1b[1;1H%c\x1b8" % letter)
