"""Count exposed background in the first frame of the LOD replacement."""
from pathlib import Path
import sys
import numpy as np
from PIL import Image

def rgb(file):
    return np.array(Image.open(file).convert("RGB"), dtype=np.int16)

def distance(a, b):
    return np.abs(a - b).max(axis=2)

def report(folder, mode):
    empty, source, first, final = (
        rgb(folder / f"{mode}-{label}.png")
        for label in ("empty","from","first","settled")
    )
    # Restrict the partial coverage case to pixels where only the new parent
    # could draw. Reversing tests the opposite, inside the returning child.
    child = distance(source, empty) > 24
    if mode == "handoff":
        samples = (~child) & (distance(final, empty) > 24)
    else:
        samples = child
    count = samples.sum()
    assert count > 1000 and child.sum() > 1000
    holes = ((distance(first, empty) <= 3) & samples).sum()
    print(f"{folder.name} {mode}: {holes}/{count} ({holes/count:.3%}) background on first frame")

for name in sys.argv[1:]:
    folder = Path(name)
    for mode in ["handoff", "full", "reverse"]:
        if (folder / f"{mode}-first.png").exists():
            report(folder, mode)
