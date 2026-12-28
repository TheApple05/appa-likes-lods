# Distant terrain in Horizon 26.4.1

The distant renderer still consumes column summaries and emits merged tile meshes. A higher screen resolution can justify finer cells inside the existing decoration footprint. The planner uses spare split capacity after saved terrain and caps the additional work at 512 parents. The ordinary near radius and the requested outer radius stay fixed.

Fine foliage keeps cutout texture orientation and can show surfaces inside a canopy. Water uses the fluid level, sprite axes and reverse winding on fine faces. Biome blending reads nearby spans in the same height band. The one-column border cannot reproduce every sample of a wide native blend kernel. New geometry may fade over an old view when that view covers the whole replacement. A locally generated parent that still needs samples can keep its displayed children until its mesh is ready.

## Image checks

The Windows Vulkan runs used an RTX 3090, seed 1234, 2560 × 1440, 70° field of view and five [saved poses](bench/fidelity.json). Each run opened its own copy of the same settled world. The full-terrain reference used 32 chunks with distant terrain disabled. It reported 3,725 loaded chunks and zero LOD quads. Both LOD runs used 12 near chunks, 32 total and Full detail. Each reported 637 loaded chunks at every settled view.

The reference depth buffer selected 2,260,118 pixels between 15 and 30 horizontal chunks from the camera. Mean absolute RGB error is in 8-bit channel values. Smaller is better. SSIM compares luminance structure and is better closer to one. All three runs used a 30 FPS cap.

| View | Previous error | Updated error | Previous SSIM | Updated SSIM |
| --- | ---: | ---: | ---: | ---: |
| Summit | 1.944 | 1.917 | 0.9801 | 0.9802 |
| Forest canopy | 1.296 | 1.284 | 0.9766 | 0.9758 |
| At water level | 1.333 | 1.179 | 0.9571 | 0.9662 |
| Ocean to beach | 0.966 | 0.753 | 0.9756 | 0.9796 |
| Wooded river | 1.210 | 0.903 | 0.9753 | 0.9817 |
| Pixel-weighted | 1.421 | 1.321 | 0.9761 | 0.9780 |

Mean absolute color error fell 7.1%. Depth was within two blocks for 99.974% of the selected pixels, up from 99.971%. Both runs had seven samples without depth. The forest canopy scene lost a little structural similarity. Animated water can be at a different phase. In the summit view the resident LOD mesh rose from 8,604,665 to 8,666,950 quads. These runs support image comparisons only.

The separate summit run at 96 total chunks kept 637 near chunks. It settled with 5,250 active tiles across four resolutions and 18,719,469 resident quads. All target tiles had samples after 21.2 seconds and full refinement took 119.3 seconds on three logical processors. This view demonstrates the draw path at longer range. It has no matched 96-chunk block reference.

## Motion checks

A six-second, 192-block summit flight reported active, listed LODs and a live source in all 181 observations. Sparse GPU depth captures sampled 160 × 90 positions per image. Each flight had 34 empty depth samples among 427,200 bottom-third positions across 89 moving images. For 32 of the 34 LOD misses, one of the three closest full-terrain camera positions had an empty sample within one grid step. Two isolated misses had no such match. The camera positions differ slightly between frames, so this cannot certify continuous coverage at every pixel.

## Reproduction

Restore the previous branch `4b869f7a611d` and the updated branch from the [bundle chain](README.md). Use the project's `tools/lod_view_bench.py` on each with the same prepared resources, `--api vulkan --width 2560 --height 1440 --fps-limit 30 --min-seconds 15 --timeout 145 --detail full --depth --probe --no-flight --scenes bench/fidelity.json`. Give each process a new output folder. Use `--world` to copy a common settled seed-1234 benchmark world, including for the full reference. Run the previous revision with `--near 32 --far 0` for the reference and both versions with `--near 12 --far 32` for the comparisons. Supply the checkout-specific binary and resource paths. From the overlay repository, score the captures with Python, NumPy, SciPy and Pillow.

```sh
python bench/fidelity_score.py reference before bench/fidelity.json before.json
python bench/fidelity_score.py reference after bench/fidelity.json after.json
```

The scorer rejects unclean exits, unsettled views, mismatched poses and incorrect reference settings. The green and blue selections are color proxies. They also include other objects with similar colors.


## Shoreline shimmer

The [native renderer comparison](bench/renderer_review/overlap) shows the same depth conflict as [Horizon PR #30490](https://github.com/horizon-rust/horizon/pull/30490). The archive includes a follow-up at `8ba8701d29a2` that writes visible tiles after shadow casters when they share an origin slot. Shader packs with their own terrain programs control their own depth. The gameplay measurements below are from the first fix, which remains in the bundle.

At `5004ba10c79e`, a finer tile takes priority over a coarser tile when both draw the same plane. A single child can appear before the other three. The parent still covers them until the transition finishes.

Two 1920 × 1080 Vulkan captures on an RTX 3090 used the same seed 1234 save, settings, warm cache and 30 fps camera path. Full detail was enabled at 6 near chunks and 32 total. Looking away and returning immediately exposed the overlap. The camera moved from (-540, 108, 54) to (-500, 102, 67) over 5.733 seconds. The field of view narrowed from 9 to 8 degrees.

On the sand below the yellow tree, a 17 × 7 pixel interior patch jumped by at least 15 brightness levels in 15 of the 29 frame pairs between frames 36 and 65 on `b8a5470e7df0`. The fixed build had zero such jumps. The largest change fell from 34.55 to 2.27 levels on a 0–255 scale. Both 90-frame stationary holds were stable. On frame 135 of a separate settled pass, the sampled canopy, grass and sugar cane regions matched pixel for pixel, and the trunk was 25 pixels wide in both builds. These are image checks on this route.
