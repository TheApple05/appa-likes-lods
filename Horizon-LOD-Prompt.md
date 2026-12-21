# Horizon LOD engineering prompt

Copy the text below into an implementation session. The [roadmap](Horizon-LOD-Plan.md) and [benchmark protocol](Horizon-LOD-Benchmarks.md) give the evidence and proposed targets.

---

Make Horizon’s distant terrain load faster, look better in motion and use less disk space than both Voxy and Distant Horizons wherever the same work can be compared. The player should see a convincing skyline as soon as they can move, fly toward it without seeing holes or abrupt changes, and return to a familiar world without waiting for it to regenerate. Keep near chunks, controls and ticks responsive throughout.

Work from the current `horizon-rust/horizon` upstream. Check the branch, open work, contribution rules and actual Rust/wgpu paths before editing. Use isolated test worlds and build directories. Preserve vanilla gameplay, save compatibility, existing Full and Reduced settings, mod hooks and server policy.

1. **Establish the truth first.** Trace a visible tile from request through cache lookup, generation, mesh, upload, first drawn frame and final refinement. Find the longest waits on cold entry, warm restart, fast flight and teleport. Test a populated world as well as a fresh seed. Record near-world readiness, visible coverage over time, time to requested detail, p95/p99 frame and tick times, CPU, GPU, RAM, VRAM, I/O and total allocated disk bytes.
2. **Challenge the obvious solution.** Write down why adding threads, raising draw distance, compressing harder or switching renderers might fail. Rank experiments by how much player-visible delay or error they can remove. Implement the strongest measured one first. Keep a reversible baseline for every change.
3. **Improve both speed and fidelity.** Reuse valid terrain, reveal independent ready areas promptly and refine the most visible errors first. Preserve mountains, floating islands, openings under bridges, tree crowns, shorelines, lighting and player builds. Keep work bounded through sudden turns, zoom, dimension changes and world-scale travel. Avoid generating every intervening chunk.
4. **Make storage small and recoverable.** Account for generated grids, decoration, saved-chunk summaries and multiplayer history separately. Test smaller allocation units before changing codecs. Bound reads, writes, memory and temporary files. Verify invalidation, interrupted writes, corruption, low space, upgrade and rollback. Protect actual saves and irreplaceable visited terrain.
5. **Prove the result.** Compare current Horizon, your candidate, Voxy and Distant Horizons on matching worlds, views, quality and hardware. Separate import, fresh generation, replay, cached reload and server delivery. Identify add-ons. Use repeatable runs, full-detail references and blind motion comparisons. Never claim a win by hiding land with fog, lowering quality, delaying playability or comparing different work.

Deliver working, independently reviewable changes, regression tests, before/after traces, matched screenshots and clips, disk and recovery results, and a per-scenario verdict against each competitor. Report losses and unsupported modes explicitly. Keep iterating on the measured bottleneck until the targets pass or a specific blocker is demonstrated. Leave publication and live deployment outside this task.
