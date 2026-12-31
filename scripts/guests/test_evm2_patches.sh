#!/usr/bin/env bash
# Run evm2's unit tests with the shared patch alone, then with the SP1 additions.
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

test_evm2() {
  # The default features add native crypto libraries that the guest does not link.
  CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${root}/guests/sp1/target}" \
    cargo test --locked --manifest-path "${stage}/evm2/Cargo.toml" --lib \
    --no-default-features --features std,map-foldhash,parse
}

# Run from the repository so that its rust-toolchain.toml selects the compiler.
cd "${root}"
git -C "${stage}" apply "${root}/guests/patches/evm2-state.patch"
test_evm2

git -C "${stage}" apply "${patches}/evm2.patch"
cp "${patches}/deferred.rs" "${stage}/evm2/src/bytecode/deferred.rs"
cp "${patches}/u256.rs" "${stage}/evm2/src/interpreter/instructions/u256.rs"
test_evm2
