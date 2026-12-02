---
title: Guest build root after sharing a Cargo target
date: 2026-12-02
category: performance-issues
module: xtask-build-guest
problem_type: build_error
component: tooling
symptoms:
  - A guest build reported current artifacts after its dependency pin changed
root_cause: cached_compile_time_path
resolution_type: cache_invalidation
severity: medium
tags: [cargo-cache, worktrees, guest-builds]
---

# Guest build root after sharing a Cargo target

The host build-tool library calculates its repository root from compile-time
`CARGO_MANIFEST_DIR`. A shared release target reused that library across two
worktrees with identical tool sources. The command was invoked in the second
worktree, but its freshness check still inspected the first worktree.

The binary dep-info named the requested checkout while the library's
`# env-dep:CARGO_MANIFEST_DIR` still named the previous one. The second checkout's
provenance file retained its old fingerprint. The reported skip therefore supplied
no evidence about that checkout.

Preserve any needed executables, stop using this package during invalidation, and
clear only the build-tool package in the selected shared target:

```sh
CARGO_TARGET_DIR="$shared_target" cargo clean --release -p xtask-build-guest
CARGO_TARGET_DIR="$shared_target" just build-guest risc0 --check
```

The SDK dependency cache remains available. Confirm the rebuilt library's dep-info
names the intended checkout. In this case the stale check then failed as expected;
the subsequent genuine RISC0 and SP1 builds refreshed that checkout and both
freshness checks passed. No provenance file was edited to make the check pass.

When preserving a prebuilt executable, bind its compiled root to its exact
worktree. Digest tools can take an explicit ELF directory; this does not change
the build controller's compiled root. A runtime repository-root interface remains
a separate tooling follow-up.
