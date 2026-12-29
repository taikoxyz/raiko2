#!/usr/bin/env bash
# Run the unit tests of evm2 with the SP1 patches applied, including the tests that the patches add.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
patches="${root}/guests/sp1/patches"
manifest="$(
  cargo metadata --locked --format-version 1 --manifest-path "${root}/guests/sp1/Cargo.toml" |
    jq -er '.packages[] | select(.name == "evm2") | .manifest_path'
)"

stage="$(mktemp -d)"
trap 'rm -rf "${stage}"' EXIT
cp -R "$(dirname "${manifest}")" "${stage}/evm2"
cd "${stage}"
git apply "${patches}/evm2.patch"
cp "${patches}/deferred.rs" evm2/src/bytecode/deferred.rs

# The default features add native crypto libraries that the guest does not link.
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${root}/guests/sp1/target}" \
  cargo test --locked --manifest-path evm2/Cargo.toml --lib \
  --no-default-features --features std,map-foldhash,parse
