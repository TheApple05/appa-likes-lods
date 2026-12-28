# Coplanar LOD surfaces

One fine tile arrives before its three neighbors. The amber coarse surface must still cover those neighbors. Inside the blue fine tile, both surfaces are at Y=64. Moving the camera used to expose alternating fragments of the coarse surface.

| Before | After |
| --- | --- |
| ![Depth ties leave amber streaks over the blue quadrant](before.png) | ![The fine quadrant stays solid blue with amber terrain around it](after.png) |

These are frame 12 of the same 24-pose pan at 960 × 540 in Horizon's renderer on [Mesa software Vulkan](https://github.com/TheApple05/horizon/actions/runs/52235703260). Each side also has 24 frames of each control, with zero differing RGB pixels between revisions.

| Measurement | Before | After |
| --- | ---: | ---: |
| Frames with coarse pixels inside the fine tile | 24 / 24 | 0 / 24 |
| Coarse wins among 3,033,049 interior samples | 2,007,783 | 0 |
| Screen pixels changing winner across consecutive poses, summed | 1,224,926 | 0 |
| Missing samples in 1,985,716 coarse-only samples | 0 | 0 |

[Horizon PR #30490](https://github.com/horizon-rust/horizon/pull/30490) merged as [b0c86d3fc62f](https://github.com/horizon-rust/horizon/commit/b0c86d3fc62f4dea027d8651059fbd46ab222bb0). The renderer step of the linked Horizon run passed. A later archive check in that run failed to unpack a temporary bundle. The [independent Fidelity replay](https://github.com/TheApple05/horizon/actions/runs/52237041869) checked the replacement bundle's SHA-256, restored the source from the public base and bundles, built Fidelity at `b8a5470e7df062d3712fe25ee4818c5da7a3a0d1` and `8ba8701d29a234d6f5f6b5e6980fc5f8b4f86c25`, and produced the same 192 PNGs byte for byte.

This replay covers native terrain. The software adapter's 128 MiB storage binding limit is below the 256 MiB that flat draws need, so it did not exercise the shared shadow origin table. A shader pack that supplies its own terrain program chooses its own depth.

## Replay the comparison

Use two disposable checkouts of Horizon, one at `a397caeaceaf33013856fcc42e439022effa5edb`, one at `f2e6c84c78de1f2a1b9c5a145a89cd534e114109`. Both use the same camera, sprite colors and daylight settings. No game assets or player worlds are needed. The harness borrows the renderer setup from each revision's scene replay example and creates one Rust example in that checkout. The two solid colors replace texture data to make depth errors easy to see.

In this directory on Linux, set `BEFORE` and `AFTER` to the checkouts' absolute paths. Use Horizon's normal Rust build dependencies plus Mesa Vulkan, Xvfb, xauth, Python, Pillow and NumPy.

```bash
set -eu
probe="$PWD"
scratch="$(mktemp -d)"
export WGPU_BACKEND=vulkan CARGO_TARGET_DIR="$scratch/target"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
ulimit -s 65536
for name in before after; do
    repo="$BEFORE"
    if [ "$name" = after ]; then repo="$AFTER"; fi
    python3 "$probe/overlap.py" "$repo"
    (cd "$repo" && cargo build --locked -p horizon-client-render --example shoreline)
    mkdir "$scratch/$name"
    (cd "$scratch/$name" && xvfb-run -a "$CARGO_TARGET_DIR/debug/examples/shoreline" "$probe/../scene" --size 960x540)
done
python3 compare_overlap.py "$scratch/before" "$scratch/after"
```

In each run Horizon draws the same 24 camera poses with the coarse surface alone, both surfaces, the fine surface alone and neither surface. The coarse tile is amber. The fine tile is blue and covers one quadrant. This is a controlled native rendering check. It doesn't measure frame time or simulate a world load.

The scorer uses the maximum absolute RGB channel difference. It counts overlap where both controls differ from the background by more than 24, discarding two pixels at silhouette edges and pixels where the two surfaces differ by 24 or less. A coarse win means the overlapping draw is closer to amber than blue. A missing surface means the draw is within three levels of the empty control. Winner changes use the same screen pixels inside the overlap in consecutive frames.
