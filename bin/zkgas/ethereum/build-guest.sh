#!/usr/bin/env bash
# Build only the observer-free Ethereum benchmark, using the existing SP1 toolchain image.
set -euo pipefail

if [[ $# != 1 ]]; then
  echo 'usage: build-guest.sh NEW_OUTPUT_DIRECTORY' >&2
  exit 2
fi
repo_root=$(git rev-parse --show-toplevel)
git_common=$(git rev-parse --path-format=absolute --git-common-dir)
shared_root=$(dirname "$git_common")
target_root=${CARGO_TARGET_DIR:-"$shared_root/target"}
image=${SP1_TOOLCHAIN_IMAGE:-raiko2-sp1-toolchain:local}
cargo_volume=${DOCKER_CARGO_CACHE_VOLUME:-raiko2-cargo-sp1}
sccache_volume=${DOCKER_SCCACHE_CACHE_VOLUME:-raiko2-sccache-sp1}
python_bin=${PYTHON_BIN:-"$HOME/.venv/bin/python"}
output=$1
[[ ! -e "$output" && ! -L "$output" ]] || { echo 'output must be a fresh directory' >&2; exit 2; }
[[ -x "$python_bin" ]] || { echo 'configure PYTHON_BIN with the managed Python environment' >&2; exit 2; }
mkdir -p "$target_root/sp1"
target_root=$(cd "$target_root/sp1" && pwd -P)
mkdir -p "$(dirname "$output")"
mkdir "$output"
output=$(cd "$output" && pwd -P)
exec 9>"$target_root/.ethereum-bench-build.lock"
flock 9
image_id=$(docker image inspect "$image" --format '{{.Id}}')
rustflags='-C passes=lower-atomic -C link-arg=-Ttext=0x00200800 -C panic=abort --cfg getrandom_backend="custom"'


source_record=$(mktemp)
trap 'rm -f "$source_record"' EXIT

record_source() {
  "$python_bin" - "$1" "$repo_root" "$target_root" "$output" "$source_record" "$image_id" "$rustflags" <<'PYTHON'
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

action = sys.argv[1]
repo, target_dir, output, snapshot = map(Path, sys.argv[2:6])
guest_crates = {
    'bin/zkgas/ethereum/core',
    'bin/zkgas/ethereum/guest',
    'crates/guest-common',
    'crates/primitives',
    'crates/primitives-shasta',
    'crates/protocol',
    'crates/protocol-shasta',
    'crates/stateless',
    'guests/sp1',
}


def git(*args):
    return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def source_hashes():
    paths = {repo / name for name in (
        'Cargo.toml',
        'Cargo.lock',
        'bin/zkgas/ethereum/Cargo.toml',
        'bin/zkgas/ethereum/Cargo.lock',
        'bin/zkgas/ethereum/build-guest.sh',
        'bin/zkgas/ethereum/host/Cargo.toml',
        'config/chain_spec_list_default.json',
    )}
    guest = repo / 'bin/zkgas/ethereum/guest'
    for directory in (guest, *guest.parents):
        if not directory.is_relative_to(repo):
            break
        for name in ('config', 'config.toml'):
            config = directory / '.cargo' / name
            if config.is_file():
                paths.add(config)

    for name in guest_crates:
        crate = repo / name
        excluded = {output, target_dir, crate / 'target'}
        for directory, subdirs, files in os.walk(crate):
            directory = Path(directory)
            subdirs[:] = [name for name in subdirs if name != '__pycache__'
                          and directory / name not in excluded]
            paths.update(directory / name for name in files if (directory / name).is_file())
    return {str(path.relative_to(repo)): sha256(path) for path in sorted(paths)}


if action == 'before':
    snapshot.write_text(json.dumps({
        'source_revision': git('rev-parse', 'HEAD'),
        'source_dirty': bool(git('status', '--porcelain')),
        'local_source_sha256': source_hashes(),
    }))
    raise SystemExit(0)

source = json.loads(snapshot.read_text())
if source['source_revision'] != git('rev-parse', 'HEAD'):
    raise SystemExit('source revision changed during the guest build')
before = source['local_source_sha256']
after = source_hashes()
if before != after:
    changed = sorted(path for path in before.keys() | after.keys()
                     if before.get(path) != after.get(path))
    raise SystemExit('guest build source changed: ' + ', '.join(changed))

features = output / 'guest-features.txt'
selected_crates = set(re.findall(r'\(/work/([^)]+)\)', features.read_text()))
if selected_crates != guest_crates:
    changed = ', '.join(sorted(selected_crates ^ guest_crates))
    raise SystemExit('guest build local dependency closure changed: ' + changed)

elf = output / 'ethereum-workload-guest'
if not elf.is_file():
    raise SystemExit('builder did not export the selected benchmark ELF')
record = {
    'schema_version': 1, 'program_kind': 'ethereum-mainnet-execution-payload',
    **source,
    'source_hash_scope': 'all selected local guest crate directories, workspace manifests, locks and config inputs',
    'toolchain_image_id': sys.argv[6],
    'guest_rustflags': sys.argv[7], 'guest_release_opt_level': 3,
    'sdk_version': '6.8.1', 'observer_enabled': False,
    'elf_sha256': sha256(elf),
    'elf_byte_length': elf.stat().st_size,
    'toolchain_report_sha256': sha256(output / 'toolchain.txt'),
    'guest_features_sha256': sha256(features),
}
with (output / 'build.json').open('x') as destination:
    json.dump(record, destination, sort_keys=True, indent=2)
    destination.write('\n')
print(json.dumps({'elf_sha256': record['elf_sha256'], 'elf_byte_length': record['elf_byte_length']}))
PYTHON
}

record_source before

docker run --rm --cpus "${BUILD_CPUS:-2}" --memory "${BUILD_MEMORY:-6g}" \
  -v "$repo_root:/work" -v "$target_root:/target" -v "$output:/export" \
  -v "$cargo_volume:/cargo" -v "$sccache_volume:/sccache" \
  -w /work/bin/zkgas/ethereum/guest \
  -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS=2 \
  -e CARGO_PROFILE_RELEASE_OPT_LEVEL=3 -e RUSTC_WRAPPER=sccache -e SCCACHE_DIR=/sccache \
  -e "HOST_UID=$(id -u)" -e "HOST_GID=$(id -g)" \
  -e "CARGO_TARGET_RISCV64IM_SUCCINCT_ZKVM_ELF_RUSTFLAGS=$rustflags" \
  -e 'CC_riscv64im_succinct_zkvm_elf=sccache riscv64-unknown-elf-gcc -specs=picolibc.specs' \
  -e 'CXX_riscv64im_succinct_zkvm_elf=sccache riscv64-unknown-elf-g++ -specs=picolibcpp.specs' \
  -e AR_riscv64im_succinct_zkvm_elf=riscv64-unknown-elf-ar \
  "$image_id" sh -lc '
    set -e
    trap '\''status=$?; chown -R "$HOST_UID:$HOST_GID" /export; exit "$status"'\'' EXIT
    rustc +succinct -Vv > /export/toolchain.txt
    cargo prove --version >> /export/toolchain.txt
    cargo prove build --ignore-rust-version --locked -p ethereum-workload-guest \
      --binaries ethereum-workload-guest --workspace-directory /work --output-directory /export
    cargo +succinct tree --locked --offline -p ethereum-workload-guest \
      --target riscv64im-succinct-zkvm-elf -e features > /export/guest-features.txt
    if grep -q '\''feature "unzen-guard"'\'' /export/guest-features.txt; then
      echo "benchmark guest unexpectedly enables observation" >&2
      exit 2
    fi
  ' 2>&1 | tee "$output/build.log"

record_source after
