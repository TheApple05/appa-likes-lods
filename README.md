# Appa Likes LODs

Horizon distant terrain development for Minecraft 26.4.1. The 26.3 overlay preserves earlier visual work.

## What is here

| Path | Contents |
| --- | --- |
| [26.4.1](horizon/26.4.1) | Changed source files at `5004ba10c79e`, with their original Horizon paths |
| [26.3](horizon/26.3) | Changed source files at `1f7bc6e78f8f` |
| [History](horizon/lod-history.bundle) | 121 project commits, including the earlier 26.4.1 branch at `d33bd181cc6e` |
| [26.4.1 update](horizon/lod-vertical-264.bundle) | Mesh scheduling, draw-list reuse, adaptive zoom and safer cache recovery after `266c4b90102e` |
| [Visual detail](horizon/lod-fidelity-264.bundle) | Foliage, water, biome blending, projected detail and continuous coverage after `4b869f7a611d` |
| [Shoreline fix](horizon/lod-shoreline-264.bundle) | Orders overlapping LOD surfaces during refinement after `b8a5470e7df0` |
| [Image comparison](Fidelity.md) | Matched 1440p captures, geometry checks, tradeoffs and reproduction steps |
| [Revisions](horizon/revisions.json) | Exact upstream bases, branch heads and Git trees |
| [Single-player retry](horizon/source-retry.patch) | [Matched game check](horizon/retry-check/) for automatic recovery after a slow server tick |
| [Implementation notes](Implementation.md) | Earlier findings, limitations and local artifact locations |
| [Development tools](bench/) | Test inputs, experiments, analysis and capture utilities |

The [plan](Horizon-LOD-Plan.md) and [benchmark notes](Horizon-LOD-Benchmarks.md) describe the original investigation. The visual comparison uses the previous LOD revision and a full-terrain reference. Paths to large results and game data in older reports refer to the original development machine. Game assets, saves, generated caches, personal settings and executables stay out of this repository.

## Restore a full source checkout

The folders above contain just the project changes. Restore the history first, then apply the 26.4.1 updates in order. Run these commands once at the repository root with a new, empty `checkout` path.

```sh
git init checkout
git -C checkout remote add upstream https://github.com/horizon-rust/horizon.git
git -C checkout fetch --depth=1 --no-tags upstream c2fa48c53ba54f2202b08cdba0fbcaf7ced29711:refs/heads/base-264 ac652f55d354b5b9a05a9d9493ea47e72e1df59f:refs/heads/base-263
git -C checkout bundle verify ../horizon/lod-history.bundle
git -C checkout fetch --no-tags ../horizon/lod-history.bundle "refs/heads/codex/*:refs/remotes/lod/*"
git -C checkout bundle verify ../horizon/lod-vertical-264.bundle
git -C checkout fetch --no-tags ../horizon/lod-vertical-264.bundle "refs/heads/codex/appa-vertical-ordinary:refs/remotes/lod/appa-vertical-ordinary"
git -C checkout bundle verify ../horizon/lod-fidelity-264.bundle
git -C checkout fetch --no-tags ../horizon/lod-fidelity-264.bundle "refs/heads/codex/appa-fidelity-integrate:refs/remotes/lod/appa-fidelity-integrate"
git -C checkout bundle verify ../horizon/lod-shoreline-264.bundle
git -C checkout fetch --no-tags ../horizon/lod-shoreline-264.bundle "refs/heads/codex/fidelity-sand-stability:refs/remotes/lod/fidelity-sand-stability"
git -C checkout switch --no-track -c appa-lods refs/remotes/lod/fidelity-sand-stability
git -C checkout rev-parse HEAD
git -C checkout rev-parse "HEAD^{tree}"
```

Expect commit `5004ba10c79e17d6c5ae01faf43a3507f730af71` and tree `c59f86b1f21b2ef5f9c36b3012c82fdb224ba0c9`. Use `refs/remotes/lod/appa-fidelity-integrate` for the original Fidelity build, `refs/remotes/lod/appa-vertical-ordinary` for the earlier 26.4.1 build or `refs/remotes/lod/appa-lods-263` for the older version in a separate checkout. Follow Horizon's build and resource preparation instructions in that checkout. The standalone retry patch targets its own clean upstream revision and should be tested separately.

Horizon source and changes retain the upstream notices and [license](horizon/26.4.1/LICENSE).
