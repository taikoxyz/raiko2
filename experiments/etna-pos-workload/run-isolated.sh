#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 6 ]]; then
  printf 'usage: run-isolated.sh ELF PACKET MODE ORIGIN_HEIGHT MAX_BLOCKS REPORT\n' >&2
  exit 2
fi
: "${ETNA_VM_RUNNER:?set ETNA_VM_RUNNER to the compiled benchmark runner}"
: "${ETNA_VM_IMAGE:?set ETNA_VM_IMAGE to an existing immutable CPU runtime image ID}"
worker_timeout=${ETNA_VM_TIMEOUT_SECONDS:-180}
if [[ ! $ETNA_VM_IMAGE =~ ^sha256:[0-9a-f]{64}$ || ! $worker_timeout =~ ^[1-9][0-9]{0,2}$ || $worker_timeout -gt 600 ]]; then
  printf 'use an immutable local image ID and a worker deadline from 1 to 600 seconds\n' >&2
  exit 2
fi
if [[ ! $3 =~ ^[0-3]$ ]]; then
  printf 'invalid diagnostic mode\n' >&2
  exit 2
fi

runner=$(realpath -e -- "$ETNA_VM_RUNNER")
elf=$(realpath -e -- "$1")
packet=$(realpath -e -- "$2")
report=$(realpath -- "$6")
if [[ ! -f $runner || ! -x $runner || ! -f $elf || ! -f $packet ]]; then
  printf 'runner, ELF and packet must be regular files, with an executable runner\n' >&2
  exit 2
fi
# The remapped container user writes only this newly created host file.
(set -o noclobber; : > "$report")
chmod 0666 -- "$report"
cid_dir=$(mktemp -d -- "$(dirname -- "$report")/.container-$3.XXXXXXXX")
cidfile=$cid_dir/cid

owned_container() {
  [[ -s $cidfile ]] || return 0
  local cid
  cid=$(<"$cidfile")
  [[ $cid =~ ^[0-9a-f]{64}$ ]] || return 1
  printf '%s\n' "$cid"
}

assert_stopped() {
  local cid active
  cid=$(owned_container) || return 1
  [[ -n $cid ]] || return 0
  active=$(timeout 3 docker container ls --quiet --no-trunc --filter "id=$cid") || return 1
  [[ -z $active ]]
}

stop_owned_container() {
  local cid
  cid=$(owned_container) || return 1
  [[ -n $cid ]] || return 0
  if assert_stopped; then
    return 0
  fi
  timeout 6 docker stop --time 4 "$cid" >/dev/null 2>&1 || true
  assert_stopped
}

interrupted() {
  trap '' TERM INT HUP
  if ! stop_owned_container; then
    printf 'unable to verify shutdown of the owned runtime; inspect its CID before retrying\n' >&2
  fi
  exit 143
}
trap interrupted TERM INT HUP

status=0
docker run --rm --cidfile "$cidfile" --pull never --network none --read-only \
  --cpus 2 --shm-size 5g --memory 8g --memory-swap 8g --pids-limit 256 \
  --cap-drop ALL --security-opt no-new-privileges:true \
  --tmpfs /tmp:rw,nosuid,nodev,exec,size=512m \
  --mount "type=bind,source=$runner,destination=/vm/runner,readonly" \
  --mount "type=bind,source=$elf,destination=/vm/program.elf,readonly" \
  --mount "type=bind,source=$packet,destination=/vm/packet.json,readonly" \
  --mount "type=bind,source=$report,destination=/output/report.json" \
  --env HOME=/tmp --env RAYON_NUM_THREADS=2 --env TOKIO_WORKER_THREADS=2 --env RUST_LOG=info \
  --entrypoint /usr/bin/timeout "$ETNA_VM_IMAGE" \
  --signal=TERM --kill-after=10s "${worker_timeout}s" \
  /vm/runner /vm/program.elf /vm/packet.json "$3" "$4" "$5" /output/report.json || status=$?

if ! stop_owned_container; then
  printf 'unable to verify shutdown of the owned runtime; inspect its CID before retrying\n' >&2
  exit 1
fi
chmod 0644 -- "$report"
exit "$status"
