#!/usr/bin/env bash
# Builds the test-only RISC Zero zk gas width guest (guests/risc0-zk-gas-width) the way
# xtask-build-guest builds the production RISC0 guest: same toolchain image, RUSTFLAGS and C
# toolchain, all read from xtask/build-guest/src/lib.rs so xtask stays their one source of truth.
# The ELF stays under <target-dir>; it is never exported to crates/guests/elf.
#
# Usage: scripts/zk-gas/build-width-guest.sh <target-dir>
# Prints the ELF path on stdout. Set RISC0_CARGO_VOLUME to reuse a Docker volume as CARGO_HOME.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
target_dir="${1:?usage: $0 <target-dir>}"
xtask="$root/xtask/build-guest/src/lib.rs"

# The value of `const <name>: &str = "...";` in xtask, unescaped.
xtask_const() {
  local value
  value="$(sed -n "s/^const $1: &str = \"\(.*\)\";\$/\1/p" "$xtask" | sed 's/\\"/"/g')"
  if [[ -z "$value" ]]; then
    echo "error: $xtask has no string const $1" >&2
    exit 1
  fi
  printf '%s' "$value"
}

image="$(xtask_const DEFAULT_RISC0_TOOLCHAIN_IMAGE)"
builder_tag="$(xtask_const DEFAULT_RISC0_GUEST_BUILDER_TAG)"
rustflags="$(xtask_const DEFAULT_RISC0_RUSTFLAGS)"
cc="$(xtask_const DEFAULT_RISC0_CC)"
cxx="$(xtask_const DEFAULT_RISC0_CXX)"
ar="$(xtask_const DEFAULT_RISC0_AR)"

# Same rebuild rule as xtask: (re)build the local image unless it carries the expected tag.
label='{{ index .Config.Labels "org.raiko2.risc0.guest-builder-tag" }}'
if [[ "$(docker image inspect -f "$label" "$image" 2>/dev/null || true)" != "$builder_tag" ]]; then
  docker build -f "$root/docker/risc0-toolchain/Dockerfile" -t "$image" \
    --build-arg "RISC0_GUEST_BUILDER_TAG=$builder_tag" "$root/docker/risc0-toolchain" >&2
fi

mkdir -p "$target_dir"
target_dir="$(cd "$target_dir" && pwd)"
cargo_home=()
if [[ -n "${RISC0_CARGO_VOLUME:-}" ]]; then
  cargo_home=(-v "$RISC0_CARGO_VOLUME:/cargo" -e CARGO_HOME=/cargo)
fi

docker run --rm --entrypoint "" \
  -v "$root:/work:ro" -v "$target_dir:/target" -w /work \
  "${cargo_home[@]}" \
  -e CARGO_TARGET_DIR=/target \
  -e "CARGO_TARGET_RISCV32IM_RISC0_ZKVM_ELF_RUSTFLAGS=$rustflags" \
  -e RISC0_FEATURE_bigint2=1 \
  -e "CC_riscv32im_risc0_zkvm_elf=$cc" \
  -e "CXX_riscv32im_risc0_zkvm_elf=$cxx" \
  -e "AR_riscv32im_risc0_zkvm_elf=$ar" \
  "$image" \
  cargo +risc0 build --release --ignore-rust-version --locked \
  --target riscv32im-risc0-zkvm-elf \
  --manifest-path /work/guests/risc0-zk-gas-width/Cargo.toml >&2

elf="$target_dir/riscv32im-risc0-zkvm-elf/release/risc0-zk-gas-width"
test -f "$elf"
echo "$elf"
