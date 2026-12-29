"""How much later than over plain SSH a key of a pane on another machine comes back in the app.

    cargo build --release -p kea -p kea-app --features kea-app/timing
    python3 crates/kea-app/timing/pairs.py <machine> [flood]

It types one key at the same moment into the app and into two plain SSH connections, as record 2 says
(`docs/decisions/2-typing-delay.md`), so a pause of the network hits all of them. The same program answers in
each. The second SSH shows how much is only chance. `answer`: it came to the app. `frame`: the app drew it.
<machine> is one of the settings of the profile in KEA_PROFILE, and its server must run. With `flood`, a pane
beside it writes as fast as it can. On a Mac, the app presses its keys itself. Elsewhere, KEA_PRESS is a program
that presses a letter for each line that it reads. It needs about 40 seconds, and the window must keep the focus."""

import json, os, pathlib, pty, queue, random, re, shlex, statistics, subprocess, sys, threading, time

HERE = pathlib.Path(__file__).resolve().parent
BIN = pathlib.Path(os.environ.get("KEA_BIN", HERE.parents[2] / "target/release"))
ECHO = (HERE / "echo.py").read_text()
IS_MAC = sys.platform == "darwin"
PAIRS, WARM_UP = 300, 5
machine, is_flood = sys.argv[1], "flood" in sys.argv[2:]


def kea(*args):
    done = subprocess.run([BIN / "kea", "--json", *map(str, args)], capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"kea {args[:4]}: {done.stderr or done.stdout}")
    return json.loads(done.stdout)


class Ssh:
    """The program in a terminal of plain SSH. By default, `ssh` holds each key for up to 20 ms to hide the
    rhythm of typing, which Kea's connection does not do."""

    def __init__(self, address):
        options = ["ControlMaster=no", "ControlPath=none", "ObscureKeystrokeTiming=no"]
        options = [word for option in options for word in ("-o", option)]
        pid, self.fd = pty.fork()
        if pid == 0:
            os.execvp("ssh", ["ssh", *options, "-t", "--", address, f"python3 -c {shlex.quote(ECHO)}"])
        self.came = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        seen = b""
        while True:
            try:
                data = os.read(self.fd, 65536)
            except OSError:
                return
            now, seen = time.monotonic(), seen[-64:] + data
            if re.search(rb"\x1b\[1;1H[A-J]", seen):
                seen = b""
                self.came.put((now,))

    def press(self):
        self.pressed = time.monotonic()
        os.write(self.fd, b"a")

    def wait(self, limit):
        (came,) = self.came.get(timeout=limit)
        return ((came - self.pressed) * 1000,)


class App:
    def __init__(self, pane):
        press = ["--press", "pairs"] if IS_MAC else []
        args = [BIN / "kea-app", *press, "--on", machine, str(pane)]
        self.app = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        # It presses a key for each line that it reads.
        self.keys = self.app
        if not IS_MAC:
            press = shlex.split(os.environ["KEA_PRESS"])
            self.keys = subprocess.Popen(press, stdin=subprocess.PIPE, text=True)
        self.came = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.app.stdout:
            if line.startswith("key "):
                _, drawn, _, came = line.split()
                self.came.put((int(came) / 1000, int(drawn) / 1000))

    def press(self):
        self.keys.stdin.write("\n")
        self.keys.stdin.flush()

    def wait(self, limit):
        return self.came.get(timeout=limit)


def begin(way, name):
    """Until it answers a key."""
    for _ in range(20):
        way.press()
        try:
            way.wait(2)
        except queue.Empty:
            continue
        time.sleep(0.5)
        while not way.came.empty():
            way.came.get()
        return
    sys.exit(f"{name} does not answer")


def part(times, share):
    return sorted(times)[max(0, -int(-share * len(times) // 1) - 1)]


def more(name, times, floor, limit=None):
    times = [a - b for a, b in zip(times, floor)]
    median, p95 = part(times, 0.5), part(times, 0.95)
    says = ""
    if limit:
        is_in = median <= limit[0] and p95 <= limit[1]
        says = f"  {'inside' if is_in else 'OVER'} the limit of {limit[0]} and {limit[1]} ms"
    print(f"{name:<16} median {median:+7.2f}  p5 {part(times, 0.05):+7.2f}  p95 {p95:+7.2f} ms{says}")


[found] = [m for m in kea("machine", "list")["machines"] if m["name"] == machine] or [None]
if not found:
    sys.exit(f"no machine '{machine}' is in the settings")
address = found["addresses"][0]
project, panes, app = f"timing-{os.getpid()}", [], None
led = kea("--on", machine, "project", "new", project)
try:
    # A new project starts an agent, which would be in the way here.
    kea("--on", machine, "pane", "end", led["pane"])
    program = ["--", "python3", "-c", ECHO]
    pane = kea("--on", machine, "tab", "new", project, *program)["pane"]
    panes.append(pane)
    if is_flood:
        panes.append(kea("--on", machine, "pane", "split", pane, *program, "flood")["pane"])
        kea("--on", machine, "pane", "focus", pane)
    app = App(pane)
    ways = {"ssh": Ssh(address), "ssh again": Ssh(address), "app": app}
    for name, way in ways.items():
        begin(way, name)
    times = {name: [] for name in ways}
    order = list(ways)
    for n in range(WARM_UP + PAIRS):
        random.shuffle(order)
        for name in order:
            ways[name].press()
        for name in order:
            took = ways[name].wait(10)
            if n >= WARM_UP:
                times[name].append(took)
        time.sleep(random.uniform(0.04, 0.12))
    floor, again = ([ms for (ms,) in times[name]] for name in ("ssh", "ssh again"))
    answer, frame = zip(*times["app"])
    print(f"{PAIRS} keys to {address}{', beside a flood' if is_flood else ''}")
    ways = [("ssh", floor), ("ssh again", again), ("app, answer", answer), ("app, frame", frame)]
    # Beside a flood, the first output after a key is not its answer.
    for name, all in [way for way in ways if not (is_flood and way[0] == "app, answer")]:
        print(f"{name:<16} median {statistics.median(all):7.2f}  p95 {part(all, 0.95):7.2f} ms")
    limit = (4, 10) if is_flood else (2, 5)
    print("More than ssh, key by key:")
    more("ssh again", again, floor)
    if not is_flood:
        more("app, answer", answer, floor, limit)
    more("app, frame", frame, floor, limit)
except queue.Empty:
    sys.exit("a key did not come back in 10 seconds")
finally:
    if app:
        app.app.terminate()
        app.keys.terminate()
    for pane in panes:
        kea("--on", machine, "pane", "end", pane)
    kea("--on", machine, "project", "remove", project)
