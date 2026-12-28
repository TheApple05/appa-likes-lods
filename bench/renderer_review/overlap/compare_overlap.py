"""Compare the overlapping LOD draw with its two isolated control surfaces."""

import json
import sys
from pathlib import Path

import numpy as np
from PIL import Image


def read(folder, case, index):
    with Image.open(folder / f"{case}-{index:02}.png") as image:
        return np.asarray(image.convert("RGB"), dtype=np.int16)


def distance(a, b):
    return np.abs(a - b).max(axis=2)


def score(folder):
    rows = []
    previous = None
    for index in range(24):
        parent, child, both, empty = (
            read(folder, case, index) for case in ("parent", "child", "both", "empty")
        )
        p, c = distance(parent, empty), distance(child, empty)
        # Ignore silhouette edges and pixels where sand and stone are hard to tell apart.
        overlap = (p > 24) & (c > 24)
        interior = overlap & (distance(parent, child) > 24)
        for axis in (0, 1):
            for offset in (-2, -1, 1, 2):
                interior &= np.roll(overlap, offset, axis=axis)
        interior[:2, :] = interior[-2:, :] = False
        interior[:, :2] = interior[:, -2:] = False
        coarse_only = (p > 24) & (c < 4)
        if interior.sum() < 1000 or coarse_only.sum() < 500:
            raise ValueError(f"{folder} frame {index}: too little geometry to compare")

        # The controls follow the exact same camera as the overlapping pair.
        coarse = distance(both, parent) < distance(both, child)
        empty_match = distance(both, empty) < 4
        wrong = coarse & interior
        flips = 0
        if previous is not None:
            prior_wrong, prior_mask = previous
            flips = int(((wrong != prior_wrong) & prior_mask & interior).sum())
        previous = wrong, interior
        rows.append(dict(
            frame=index,
            child_samples=int(interior.sum()),
            coarse_wins=int(wrong.sum()),
            screen_winner_flips=flips,
            missing_child=int((empty_match & interior).sum()),
            held_samples=int(coarse_only.sum()),
            missing_parent=int((empty_match & coarse_only).sum()),
        ))
    totals = {k: sum(row[k] for row in rows) for k in rows[0] if k != "frame"}
    totals["frames_with_coarse_wins"] = sum(row["coarse_wins"] > 0 for row in rows)
    print(folder.name, totals)
    data = {"summary": totals, "frames": rows}
    (folder / "scores.json").write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    before, after = map(Path, sys.argv[1:])
    for path in (before, after):
        score(path)
    for control in ("parent", "child", "empty"):
        changed = sum(
            int((distance(read(before, control, i), read(after, control, i)) > 0).sum())
            for i in range(24)
        )
        print(control, "control pixels differing between revisions:", changed)
