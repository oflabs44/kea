"""late.py <output of the timing build>...: the frames that came late while the text moved, and what they did.

Late: more than 1.5 times the usual time after the one before. Early: less than half of it, so two frames fall into one
moment of the screen. As in `even.py`, only frames count where the five steps around one are 3 points or more on average.
Each part of a frame (`src/timing/parts.rs`) is given for the late ones, those just before a late one, and all others: the
median, and the longest.
"""

import sys
from collections import Counter

# Longer than this, the text rested. In microseconds.
PAUSE = 50_000


def read(lines):
    frames, skips, places = [], [], {}
    for line in lines:
        words = line.split()
        if words[:1] == ["parts"]:
            values = {name: int(value) for name, value in (word.split("=") for word in words[5:])}
            frames.append((int(words[1]), int(words[2]), words[3], words[4], values))
        elif words[:1] == ["skip"]:
            skips.append((int(words[1]), words[2]))
        elif words[:1] == ["place"]:
            places[int(words[1])] = float(words[2])
    steps, before = [], None
    for frame in frames:
        place = places.get(frame[0], before)
        steps.append(0 if before is None else place - before)
        before = place
    fast = [
        frame
        for at, frame in enumerate(frames)
        if frame[1] < PAUSE and abs(sum(steps[max(0, at - 2) : at + 3])) >= 15
    ]
    if not fast:
        return [], []
    return fast, [why for at, why in skips if fast[0][0] < at <= fast[-1][0]]


def tell(name, frames, skips):
    if len(frames) < 10:
        return print(name, "the text did not move")
    gaps = sorted(frame[1] for frame in frames)
    usual = gaps[len(gaps) // 2]
    late = [at for at, frame in enumerate(frames) if frame[1] > 1.5 * usual]
    early = sum(gap < 0.5 * usual for gap in gaps)
    print(f"{name}: {len(late)} of {len(frames)} late, {early} early, usual {usual / 1000:.1f} ms")
    print("  why now:", dict(Counter(frame[2] for frame in frames)), " skipped:", dict(Counter(skips)))
    before = {at - 1 for at in late} - set(late) - {-1}
    groups = {
        "late": [frames[at] for at in late],
        "before": [frames[at] for at in sorted(before)],
        "others": [frame for at, frame in enumerate(frames) if at not in before and at not in late],
    }
    print(f"  {'':9}" + "".join(f"{group + ' ' + str(len(of)):>16}" for group, of in groups.items()))
    for part in frames[0][4]:
        cells = []
        for of in groups.values():
            values = sorted(frame[4][part] for frame in of)
            cells.append(f"{values[len(values) // 2]} / {values[-1]}" if values else "-")
        print(f"  {part:9}" + "".join(f"{cell:>16}" for cell in cells))


if __name__ == "__main__":
    for name in sys.argv[1:]:
        with open(name) as lines:
            tell(name, *read(lines))
