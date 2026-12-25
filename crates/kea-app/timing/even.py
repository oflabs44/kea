"""even.py <output of the timing build>...: how evenly the wheel or the trackpad moved the text.

A step is how far the text went from one frame to the next. Of the frames where the five steps around one are 3 points
or more on average: how far the step in the middle is from that average (half of them, nine of ten), and zigzag: the
step is larger than both beside it, or smaller than both, by more than 15 percent of the average.
"""

import sys


def steps(lines):
    """Frames where the text did not move have no `place`, and are steps of 0 between two that have one."""
    frames, places = [], {}
    for line in lines:
        words = line.split()
        if words[:1] == ["frame"]:
            frames.append(int(words[1]))
        elif words[:1] == ["place"]:
            places[int(words[1])] = float(words[2])
    out, before = [], None
    for frame in frames:
        place = places.get(frame, before)
        if place is not None and before is not None:
            out.append(place - before)
        before = place
    return out


def even(steps):
    off, zigzag = [], 0
    for at in range(2, len(steps) - 2):
        mean = sum(steps[at - 2 : at + 3]) / 5
        if abs(mean) < 3:
            continue
        off.append(abs(steps[at] - mean) / abs(mean) * 100)
        before, after = steps[at] - steps[at - 1], steps[at] - steps[at + 1]
        zigzag += before * after > 0 and min(abs(before), abs(after)) > 0.15 * abs(mean)
    if not off:
        return "the text did not move"
    off.sort()
    half, most = off[len(off) // 2], off[len(off) * 9 // 10]
    return f"half {half:.1f} %, nine of ten {most:.1f} %, zigzag {zigzag / len(off) * 100:.1f} %, of {len(off)} frames"


if __name__ == "__main__":
    for name in sys.argv[1:]:
        with open(name) as lines:
            all = steps(lines)
        print(name, even(all))
        end = max((at for at, step in enumerate(all) if abs(step) >= 3), default=0)
        print("  the last steps:", *(f"{step:.1f}" for step in all[max(0, end - 40) : end + 1]))
