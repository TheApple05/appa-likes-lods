# Reproduce the distant terrain comparisons

These are small offscreen scenes for Horizon 26.4.1. Each uses the checkout's real renderer, its Vulkan shaders and its own asset loader. The camera, lighting and view size stay fixed across each pair. This checks rendering behavior in isolation. It does not measure frame time, world generation or server behavior.

Run the same procedure on Horizon at `98d730b91264bf13ce093bd60e7ae2c27e79478c` and on the branch being reviewed. Use a temporary checkout. Supply an existing 26.4.1 resource directory. No game assets or player saves are included. The scene contains daylight settings and no captured meshes.

From this directory, in PowerShell, set `$checkout` and `$resources` to absolute paths. Choose a fresh output directory for each revision.

```powershell
$probe = (Get-Location).Path
$output = Join-Path $probe (git -C $checkout rev-parse --short HEAD)
New-Item -ItemType Directory -Path $output
python make_probe.py $checkout
$env:WGPU_BACKEND = "vulkan"
$env:RUST_MIN_STACK = "16777216"
$env:CARGO_TARGET_DIR = Join-Path $probe "target"
Push-Location $checkout
cargo build --locked --profile fast --config profile.fast.package.horizon-client-render.opt-level=0 -p horizon-client-render --example lod_review
Pop-Location
Push-Location $output
foreach ($case in 'handoff','full','reverse','water','leaves','leaves-opaque','leaves-hidden','tint','tint-off','sample') {
    $env:LOD_CASE = $case
    & "$env:CARGO_TARGET_DIR\fast\examples\lod_review.exe" "$probe\scene" --root $resources --size 960x540
}
Pop-Location
python background.py $output
```

The generator places one untracked example, `crates/horizon-client-render/examples/lod_review.rs`, in the checkout. It borrows initialization from the existing scene replay example. Remove the generated file before running the generator again in that checkout. The pixel counter requires NumPy and Pillow.

## Cases

* `handoff` replaces one 16×16 stone child with a 32×32 sand parent. Count background pixels inside the settled parent but outside the original child. The first frame should fill that area.
* `full` supplies all four stone children. Here the normal transition should still start on stone.
* `reverse` immediately requests the retiring child again and limits the next upload to one tile. Count background inside the original child while the next tile is queued.
* `water` feeds the far mesher a stepped stream with levels 0, 2, 4 and 7, with a raised source behind it.
* `leaves` puts oak and birch crowns over logs with cutout leaves enabled and leaf culling off. `leaves-opaque` uses the same columns with cutouts disabled. The leaves branch also includes a Hidden culling control using the same crowns.
* `sample` observes the same marked 32×32 area from above while the planning camera moves 17 blocks. The local source holds the parent’s first sample until a screenshot is taken beyond the 600 ms fade. The logs count children retired before the parent mesh arrived.
* `tint` supplies a grass surface spanning two biomes with a blend radius of 3. `tint-off` uses radius 0 on the same columns.

The covered areas are measured against an empty frame from the same run. A sample belongs to the terrain mask when its maximum absolute RGB channel difference from the empty frame exceeds 24. It counts as background when the difference is at most 3.
