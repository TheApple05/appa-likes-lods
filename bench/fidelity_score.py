"""Compare settled Horizon views against the same poses drawn with full terrain."""

import argparse
import json
from pathlib import Path

import numpy as np

import image_scores as score


def compare(reference, test, scenes):
    score.cases = scenes
    cases = json.loads(scenes.read_text())
    rows = []
    settings = []
    for run in (reference, test):
        meta = json.loads((run / "summary.json").read_text())
        assert meta["exit_code"] == 0 and not meta["shutdown"]["forced"]
        assert [view["name"] for view in meta["scenes"]] == [c["name"] for c in cases]
        assert all(view["stop_reason"] == "settled" for view in meta["scenes"])
        for view in meta["scenes"]:
            last = view["last"]
            assert last["effective_distance"] == meta["args"]["far"]
            assert bool(last["resident_quads"]) == bool(meta["args"]["far"])
        settings.append(meta["args"])
    ref, lod = settings
    assert (ref["width"], ref["height"]) == (2560, 1440)
    for field in ("seed", "api", "width", "height", "world", "fps_limit", "detail"):
        assert ref[field] == lod[field], f"unmatched {field}"
    assert ref["far"] == 0 and ref["near"] == lod["far"] >= 32
    assert lod["near"] < 15

    for i, case in enumerate(cases):
        images, radii = [], []
        for run in (reference, test):
            path = run / f"settled-{i}.png"
            score.check_horizon(run, i, path)
            images.append(score.color(path))
            radii.append(score.horizon_depth(path, i))
        a, b = images
        d, observed = radii
        for metrics in score.metrics(a, b, d, observed):
            rows.append(dict(scene=case["name"], **metrics))
            if metrics["region"] == "far":
                keys = ("mae", "ssim", "within_two_blocks", "depth_missing")
                print(case["name"], *(f"{metrics[k]:.5f}" for k in keys), flush=True)

        # Colour proxies use the reference only. They are not material IDs.
        r, g, blue = a.transpose(2, 0, 1)
        errors = np.abs(a - b).mean(axis=2)
        for label, mask in (
            ("green", (g > r + 6) & (g > blue + 6)),
            ("blue", (blue > g + 16) & (blue > r + 20)),
        ):
            select = mask & (d >= 15) & (d <= 30)
            if not np.any(select):
                continue
            delta = np.abs(d[select] - observed[select]) * 16
            rows.append(
                dict(
                    scene=case["name"],
                    region=label,
                    pixels=int(select.sum()),
                    mae=float(errors[select].mean()),
                    within_two_blocks=float((delta <= 2).mean()),
                )
            )
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("reference", "test", "scenes", "output"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    result = compare(args.reference, args.test, args.scenes)
    args.output.write_text(json.dumps(result, indent=2) + "\n")
