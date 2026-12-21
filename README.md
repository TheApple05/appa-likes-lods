# Appa Likes LODs

Private working copy of Horizon distant terrain development. The active experiment targets Minecraft 26.4.1. The 26.3 line is kept for the earlier visual work.

## What is here

| Path | Contents |
| --- | --- |
| [26.4.1](horizon/26.4.1) | Changed source files at `266c4b90102e`, with their original Horizon paths |
| [26.3](horizon/26.3) | Changed source files at `1f7bc6e78f8f` |
| [History](horizon/lod-history.bundle) | 121 project commits, including the earlier 26.4.1 branch at `d33bd181cc6e` |
| [Revisions](horizon/revisions.json) | Exact upstream bases, branch heads and Git trees |
| [Single-player retry](horizon/source-retry.patch) | [Matched game check](horizon/retry-check/) for automatic recovery after a slow server tick |
| [Implementation notes](Implementation.md) | Earlier findings, limitations and local artifact locations |
| [Development tools](bench/) | Test inputs, experiments, analysis and capture utilities |

The [plan](Horizon-LOD-Plan.md) and [benchmark notes](Horizon-LOD-Benchmarks.md) describe the original investigation. The current comparison is with stock Horizon. Paths to large results and game data in older reports refer to the original development machine. Game assets, saves, generated caches, personal settings and executables stay out of this repository.

## Restore a full source checkout

The folders above contain just the project changes. The bundle preserves commits relative to two public Horizon bases. Run these commands once at the repository root with a new, empty `checkout` path.

```sh
git init checkout
git -C checkout remote add upstream https://github.com/horizon-rust/horizon.git
git -C checkout fetch --depth=1 --no-tags upstream c2fa48c53ba54f2202b08cdba0fbcaf7ced29711:refs/heads/base-264 ac652f55d354b5b9a05a9d9493ea47e72e1df59f:refs/heads/base-263
git -C checkout bundle verify ../horizon/lod-history.bundle
git -C checkout fetch --no-tags ../horizon/lod-history.bundle "refs/heads/codex/*:refs/remotes/lod/*"
git -C checkout switch --no-track -c appa-lods refs/remotes/lod/appa-lods-next
git -C checkout rev-parse HEAD
```

The expected head is `266c4b90102e9a054f5fdd0b44d3f8d301ee00da`. Use `refs/remotes/lod/appa-lods-263` for the older version in a separate checkout. Follow Horizon's build and resource preparation instructions in that checkout. The standalone retry patch targets its own clean upstream revision and should be tested separately.

Horizon source and changes retain the upstream notices and [license](horizon/26.4.1/LICENSE).
